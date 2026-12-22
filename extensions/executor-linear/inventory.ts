export interface LinearCommentNode {
  readonly body?: string | null;
  readonly user?: { readonly name?: string | null } | null;
}

export interface LinearIssueNode {
  readonly id?: string | null;
  readonly identifier?: string | null;
  readonly title?: string | null;
  readonly description?: string | null;
  readonly url?: string | null;
  readonly state?: { readonly name?: string | null } | null;
  readonly assignee?: { readonly name?: string | null } | null;
  readonly creator?: { readonly name?: string | null } | null;
  readonly team?: { readonly key?: string | null; readonly name?: string | null } | null;
  readonly labels?: { readonly nodes?: readonly { readonly name?: string | null }[] | null } | null;
  readonly comments?: { readonly nodes?: readonly LinearCommentNode[] | null } | null;
}

export interface LinearIssuesResponse {
  readonly data?: {
    readonly issues?: {
      readonly nodes?: readonly LinearIssueNode[] | null;
      readonly pageInfo?: {
        readonly hasNextPage?: boolean | null;
        readonly endCursor?: string | null;
      } | null;
    } | null;
  } | null;
  readonly errors?: readonly { readonly message?: string }[] | null;
}

export interface IssuesOptions {
  readonly cursor?: string;
  readonly pageSize?: number;
  readonly includeArchived?: boolean;
  readonly sleep?: (ms: number) => Promise<void>;
}

export const ISSUES_QUERY = `
query EveryindexLinearIssues($first: Int!, $after: String, $includeArchived: Boolean) {
  issues(first: $first, after: $after, includeArchived: $includeArchived) {
    nodes {
      id
      identifier
      title
      description
      url
      state { name }
      assignee { name }
      creator { name }
      team { key name }
      labels(first: 20) { nodes { name } }
      comments(first: 20) { nodes { body user { name } } }
    }
    pageInfo {
      hasNextPage
      endCursor
    }
  }
}
`;

const RETRY_DELAYS_MS = [1000, 2000, 4000, 8000];

function isRetryableError(err: unknown): boolean {
  const status =
    typeof err === "object" && err !== null && "status" in err
      ? Number((err as { status: unknown }).status)
      : NaN;
  if (status === 429 || (status >= 500 && status <= 504)) return true;
  const msg = err instanceof Error ? err.message : String(err);
  return /\b(429|500|502|503|504)\b/i.test(msg);
}

async function withRetry<T>(fn: () => Promise<T>, sleep: (ms: number) => Promise<void>): Promise<T> {
  let attempt = 0;
  for (;;) {
    try {
      return await fn();
    } catch (err) {
      if (attempt >= RETRY_DELAYS_MS.length || !isRetryableError(err)) throw err;
      await sleep(RETRY_DELAYS_MS[attempt++]);
    }
  }
}

export async function issuesPage(
  graphql: (query: string, variables: Record<string, unknown>) => Promise<LinearIssuesResponse>,
  options: IssuesOptions = {},
) {
  const first = Math.min(Math.max(Math.trunc(options.pageSize ?? 50), 1), 100);
  const sleep = options.sleep ?? ((ms: number) => new Promise<void>((resolve) => setTimeout(resolve, ms)));
  const variables: Record<string, unknown> = {
    first,
    ...(options.cursor ? { after: options.cursor } : {}),
    ...(options.includeArchived !== undefined ? { includeArchived: options.includeArchived } : {}),
  };
  const response = await withRetry(() => graphql(ISSUES_QUERY, variables), sleep);
  if (response.errors && response.errors.length > 0) {
    throw new Error(response.errors[0]?.message || "Linear GraphQL error");
  }
  const connection = response.data?.issues;
  if (!connection || !Array.isArray(connection.nodes)) {
    throw new Error("Malformed Linear issues response");
  }
  const hasNext = Boolean(connection.pageInfo?.hasNextPage);
  const endCursor = connection.pageInfo?.endCursor ?? null;
  if (hasNext && (typeof endCursor !== "string" || !endCursor)) {
    throw new Error("Invalid Linear pagination cursor");
  }

  const issues = connection.nodes.map((node) => {
    if (!node?.id || typeof node.id !== "string") {
      throw new Error("Missing Linear issue ID");
    }
    const identifier = (node.identifier ?? "").trim();
    const rawTitle = (node.title ?? "").trim();
    const title = [identifier, rawTitle].filter(Boolean).join(" ") || "(untitled issue)";
    const status = (node.state?.name ?? "").trim();
    const author = (node.assignee?.name ?? node.creator?.name ?? "").trim();
    const description = (node.description ?? "").trim();
    const url = (node.url ?? "").trim();

    const noteLines: string[] = [];
    if (node.team?.name || node.team?.key) {
      const teamName = (node.team.name ?? "").trim();
      const teamKey = (node.team.key ?? "").trim();
      noteLines.push(teamName && teamKey ? `Team: ${teamName} (${teamKey})` : `Team: ${teamName || teamKey}`);
    }
    const labels = (node.labels?.nodes ?? [])
      .map((l) => (l?.name ?? "").trim())
      .filter(Boolean);
    if (labels.length > 0) {
      noteLines.push(`Labels: ${labels.join(", ")}`);
    }
    for (const c of node.comments?.nodes ?? []) {
      const body = (c?.body ?? "").trim();
      if (!body) continue;
      const who = (c?.user?.name ?? "").trim();
      noteLines.push(who ? `${who}: ${body}` : body);
    }

    return {
      id: node.id,
      identifier,
      title,
      status,
      author,
      description,
      notes: noteLines.join("\n"),
      url,
    };
  });

  return {
    issues,
    nextCursor: hasNext ? endCursor : null,
  };
}
