import {
  boolean,
  defineApp,
  defineProvider,
  mutation,
  number,
  object,
  query,
  router,
  secrets,
  string,
  withApprovals,
} from "apps";
import { always } from "apps/operations/approval";
import { issuesPage, type LinearIssuesResponse } from "./inventory.js";

const endpoint = "https://api.linear.app/graphql";

async function linearGraphql<T>(
  ctx: { readonly fetch: typeof fetch; readonly signal: AbortSignal },
  apiKey: string,
  queryText: string,
  variables: Record<string, unknown> = {},
): Promise<T> {
  const response = await ctx.fetch(endpoint, {
    method: "POST",
    signal: ctx.signal,
    headers: {
      Authorization: apiKey,
      "Content-Type": "application/json",
    },
    body: JSON.stringify({ query: queryText, variables }),
  });
  if (!response.ok) {
    throw Object.assign(new Error(`Linear HTTP ${response.status}`), { status: response.status });
  }
  return (await response.json()) as T;
}

const linear = defineProvider({
  name: "Linear",
  hosts: ["api.linear.app"],
  auth: {
    token: secrets({
      label: "Personal API key",
      fields: object({ apiKey: string({ minLength: 1 }) }),
    }),
  },
  async health({ account, fetch, signal }) {
    const res = await linearGraphql<{
      data?: { viewer?: { id?: string; name?: string; email?: string } };
      errors?: { message?: string }[];
    }>({ fetch, signal }, account.fields.apiKey, "{ viewer { id name email } }");
    const viewer = res.data?.viewer;
    if (!viewer?.id) throw new Error(res.errors?.[0]?.message || "Invalid Linear API key");
    return {
      accountInfo: {
        externalId: viewer.id,
        displayName: viewer.name || viewer.email || viewer.id,
      },
    };
  },
});

export default defineApp(
  { user: { accounts: { linear: linear.many() } } },
  async ({ user }) => {
    const getKey = () => {
      const acct = user?.accounts.linear?.[0];
      if (!acct?.fields?.apiKey) throw new Error("No Linear account is linked. Connect one first.");
      return acct.fields.apiKey;
    };

    const issues = query(
      {
        description: "List a page of Linear issues with state, assignee, labels, description and comments.",
        input: object({
          cursor: string().optional(),
          pageSize: number().optional(),
          includeArchived: boolean().optional(),
        }),
      },
      async (ctx, input) =>
        issuesPage(
          (q, vars) => linearGraphql<LinearIssuesResponse>(ctx, getKey(), q, vars),
          {
            cursor: input.cursor,
            pageSize: input.pageSize,
            includeArchived: input.includeArchived,
          },
        ),
    );

    const teams = query(
      {
        description: "List Linear teams with their IDs, keys and names.",
        input: object({}),
      },
      async (ctx) => {
        const res = await linearGraphql<{
          data?: { teams?: { nodes?: { id: string; key: string; name: string }[] } };
          errors?: { message?: string }[];
        }>(ctx, getKey(), "{ teams { nodes { id key name } } }");
        if (res.errors?.length) throw new Error(res.errors[0]?.message || "Linear GraphQL error");
        return { teams: res.data?.teams?.nodes ?? [] };
      },
    );

    const createIssue = mutation(
      {
        description: "Create a new Linear issue in a team.",
        input: object({
          teamId: string({ minLength: 1 }),
          title: string({ minLength: 1 }),
          description: string().optional(),
        }),
      },
      async (ctx, input) => {
        const res = await linearGraphql<{
          data?: { issueCreate?: { success: boolean; issue?: { id: string; identifier: string; url: string } } };
          errors?: { message?: string }[];
        }>(
          ctx,
          getKey(),
          "mutation($input: IssueCreateInput!) { issueCreate(input: $input) { success issue { id identifier url } } }",
          { input },
        );
        if (res.errors?.length) throw new Error(res.errors[0]?.message || "Linear GraphQL error");
        return res.data?.issueCreate ?? { success: false };
      },
    );

    const addComment = mutation(
      {
        description: "Add a comment to a Linear issue by issue ID.",
        input: object({
          issueId: string({ minLength: 1 }),
          body: string({ minLength: 1 }),
        }),
      },
      async (ctx, input) => {
        const res = await linearGraphql<{
          data?: { commentCreate?: { success: boolean; comment?: { id: string; url: string } } };
          errors?: { message?: string }[];
        }>(
          ctx,
          getKey(),
          "mutation($input: CommentCreateInput!) { commentCreate(input: $input) { success comment { id url } } }",
          { input },
        );
        if (res.errors?.length) throw new Error(res.errors[0]?.message || "Linear GraphQL error");
        return res.data?.commentCreate ?? { success: false };
      },
    );

    const tools = withApprovals(
      router(
        { issues, teams, createIssue, addComment },
        { title: "Linear", description: "Index Linear issues and comments, and create or comment on issues." },
      ),
      (tool) => (tool.kind === "mutation" ? always() : undefined),
    );
    return { tools };
  },
);
