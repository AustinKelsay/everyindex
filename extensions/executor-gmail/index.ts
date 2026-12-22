import {
  accountRouter,
  decodeJson,
  defineApp,
  defineProvider,
  number,
  oauth2,
  object,
  query,
  router,
  string,
  withApprovals,
} from "apps";
import { always } from "apps/operations/approval";
import { liveOpenapiRouter } from "apps/openapi";
import { icons } from "./icon.js";
import { addresses, single } from "./tools/shared.js";
import { gmail as gmailTools } from "./tools/gmail.js";
import { options } from "./openapi.js";
import {
  inventoryPage,
  listMessageIds,
  readDecodedMessage,
  type GmailMessage,
  type MessageListPage,
} from "./inventory.js";

const base = "https://gmail.googleapis.com/gmail/v1/users/me";
const Profile = object({ emailAddress: string() });

async function gmailGetJson<T>(
  ctx: { readonly fetch: typeof fetch; readonly signal: AbortSignal },
  token: string,
  path: string,
  params: Record<string, string | number | boolean | undefined>,
): Promise<T> {
  const url = new URL(base + path);
  for (const [k, v] of Object.entries(params)) {
    if (v !== undefined) url.searchParams.set(k, String(v));
  }
  const response = await ctx.fetch(url.toString(), {
    signal: ctx.signal,
    headers: { Authorization: `Bearer ${token}` },
  });
  if (!response.ok) {
    let reason = "";
    try {
      const body = (await response.json()) as { error?: { status?: string; errors?: { reason?: string }[] } };
      reason = body?.error?.errors?.[0]?.reason || body?.error?.status || "";
    } catch {
      // Ignore non-JSON error body
    }
    throw Object.assign(
      new Error(`Gmail HTTP ${response.status}${reason ? ` (${reason})` : ""}`),
      { status: response.status, reason },
    );
  }
  return (await response.json()) as T;
}

const gmail = defineProvider({
  name: "Gmail",
  hosts: ["gmail.googleapis.com"],
  auth: {
    oauth: oauth2({
      discover: "https://accounts.google.com",
      scopes: [
        "https://mail.google.com/",
        "https://www.googleapis.com/auth/gmail.settings.basic",
      ],
      authorizationParams: { access_type: "offline", prompt: "consent" },
    }),
  },
  async health({ account, fetch, signal }) {
    const response = await fetch(`${base}/profile`, {
      signal,
      headers: { Authorization: `Bearer ${account.fields.access_token}` },
    });
    const me = await decodeJson(response, Profile);
    return { accountInfo: { externalId: me.emailAddress, email: me.emailAddress } };
  },
});

export default defineApp(
  { user: { accounts: { gmail: gmail.many() } }, icons },
  async ({ user, cache, fetch, signal }) => {
    const source = { accounts: user?.accounts.gmail ?? [], address: addresses.gmail, api: () => "api" };
    const curated = gmailTools(source);
    const inventory = query(
      {
        description:
          "List a page of decoded Gmail messages for one linked account with full nextPageToken pagination.",
        input: object({
          account: string({ minLength: 1 }),
          query: string().optional(),
          pageToken: string().optional(),
          pageSize: number().optional(),
        }),
      },
      async (ctx, input) => {
        const target = await single(ctx, source, input.account);
        const token = target.account.fields.access_token;
        return inventoryPage(
          (params) => gmailGetJson<MessageListPage>(ctx, token, "/messages", params),
          (id) => gmailGetJson<GmailMessage>(ctx, token, `/messages/${encodeURIComponent(id)}`, { format: "full" }),
          target.email,
          {
            query: input.query,
            pageToken: input.pageToken,
            pageSize: input.pageSize,
          },
        );
      },
    );
    const messageIds = query(
      {
        description:
          "List a page of up to 500 Gmail message IDs for one linked account with full nextPageToken pagination.",
        input: object({
          account: string({ minLength: 1 }),
          query: string().optional(),
          pageToken: string().optional(),
          pageSize: number().optional(),
        }),
      },
      async (ctx, input) => {
        const target = await single(ctx, source, input.account);
        const token = target.account.fields.access_token;
        return listMessageIds(
          (params) => gmailGetJson<MessageListPage>(ctx, token, "/messages", params),
          {
            query: input.query,
            pageToken: input.pageToken,
            pageSize: input.pageSize,
          },
        );
      },
    );
    const message = query(
      {
        description: "Read one Gmail message as decoded plain text with subject, sender, recipient, preview and body.",
        input: object({
          account: string({ minLength: 1 }),
          id: string({ minLength: 1 }),
        }),
      },
      async (ctx, input) => {
        const target = await single(ctx, source, input.account);
        const token = target.account.fields.access_token;
        return readDecodedMessage(
          (id) => gmailGetJson<GmailMessage>(ctx, token, `/messages/${encodeURIComponent(id)}`, { format: "full" }),
          target.email,
          input.id,
        );
      },
    );
    return {
      tools: router(
        {
          ...curated.tools,
          inventory,
          messageIds,
          message,
          api: router(
            await accountRouter(
              user?.accounts.gmail ?? [],
              (account) =>
                withApprovals(liveOpenapiRouter({ ...options, cache, fetch, signal, account }), (tool) =>
                  tool.kind === "mutation" ? always() : undefined,
                ),
              { signal },
            ),
            {
              title: "Gmail API",
              description: "The complete Gmail API, per account: every tool takes accountId and the API's own input.",
            },
          ),
        },
        {
          instructions: curated.meta.instructions,
          title: "Gmail",
          description:
            "Index, read, search, send and organize Gmail messages, threads, drafts, labels, filters and settings.",
          icons,
        },
      ),
    };
  },
);
