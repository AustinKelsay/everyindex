import {
  boolean,
  defineApp,
  defineProvider,
  number,
  object,
  plain,
  query,
  router,
  secrets,
  string,
} from "apps";
import {
  accountsInventory,
  transactionsPage,
  type PlaidAccountsResponse,
  type PlaidCall,
} from "./inventory.js";

const PLAID_HOSTS: Record<string, string> = {
  production: "https://production.plaid.com",
  sandbox: "https://sandbox.plaid.com",
  development: "https://development.plaid.com",
};

interface PlaidFields {
  readonly clientId: string;
  readonly secret: string;
  readonly accessToken: string;
  readonly environment?: string;
  readonly label?: string;
}

function resolveHost(environment?: string): string {
  const key = (environment ?? "production").trim().toLowerCase() || "production";
  const host = PLAID_HOSTS[key];
  if (!host) {
    throw new Error("Unsupported Plaid environment (expected production or sandbox)");
  }
  return host;
}

function makePlaidCaller(
  ctx: { readonly fetch: typeof fetch; readonly signal: AbortSignal },
  fields: PlaidFields,
): PlaidCall {
  const base = resolveHost(fields.environment);
  return async <T>(path: string, body: Record<string, unknown>): Promise<T> => {
    const response = await ctx.fetch(`${base}${path}`, {
      method: "POST",
      signal: ctx.signal,
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({
        client_id: fields.clientId,
        secret: fields.secret,
        access_token: fields.accessToken,
        ...body,
      }),
    });
    const text = await response.text();
    let parsed: unknown;
    try {
      parsed = text ? JSON.parse(text) : {};
    } catch {
      parsed = {};
    }
    if (!response.ok) {
      const code =
        typeof parsed === "object" && parsed !== null && "error_code" in parsed
          ? String((parsed as { error_code: unknown }).error_code)
          : `HTTP_${response.status}`;
      throw Object.assign(new Error(`Plaid ${code} (HTTP ${response.status})`), {
        status: response.status,
      });
    }
    return parsed as T;
  };
}

const plaid = defineProvider({
  name: "Plaid Read-Only",
  hosts: ["production.plaid.com", "sandbox.plaid.com", "development.plaid.com"],
  auth: {
    credentials: secrets({
      label: "Plaid Item Credentials",
      fields: object({
        label: plain(string({ minLength: 1 })),
        environment: plain(string({ minLength: 1 })),
        clientId: string({ minLength: 1 }),
        secret: string({ minLength: 1 }),
        accessToken: string({ minLength: 1 }),
      }),
    }),
  },
  async health({ account, fetch, signal }) {
    const call = makePlaidCaller({ fetch, signal }, account.fields);
    const res = await call<PlaidAccountsResponse>("/accounts/get", {});
    const itemId = res.item?.item_id;
    if (!itemId) {
      throw new Error("Plaid credentials validated without an item_id");
    }
    const label = account.fields.label?.trim();
    return {
      accountInfo: {
        externalId: itemId,
        displayName: label || `Plaid (${itemId.slice(0, 8)})`,
      },
    };
  },
});

export default defineApp(
  { user: { accounts: { plaid: plaid.many() } } },
  async ({ user }) => {
    const selectAccounts = (filter?: string) => {
      const linked = user?.accounts.plaid ?? [];
      if (linked.length === 0) {
        throw new Error("No Plaid account is linked. Connect one first.");
      }
      const needle = filter?.trim().toLowerCase();
      if (!needle) return linked;
      const matches = linked.filter((acct) => {
        const ext = (acct.externalId ?? "").toLowerCase();
        const label = (acct.fields.label ?? "").trim().toLowerCase();
        return ext === needle || label === needle;
      });
      if (matches.length === 0) {
        throw new Error("No linked Plaid account matches the requested filter.");
      }
      return matches;
    };

    const accounts = query(
      {
        description:
          "Read-only list of linked bank and credit card accounts with balances, available funds, and credit limits.",
        input: object({
          account: string().optional(),
          refreshBalances: boolean().optional(),
        }),
      },
      async (ctx, input) => {
        const selected = selectAccounts(input.account);
        return accountsInventory(
          selected.map((acct) => ({
            label: acct.fields.label?.trim() || acct.externalId,
            call: makePlaidCaller(ctx, acct.fields),
          })),
          { refreshBalances: input.refreshBalances },
        );
      },
    );

    const transactions = query(
      {
        description:
          "Read-only paginated list of recent transactions for a linked Plaid bank item.",
        input: object({
          account: string().optional(),
          days: number().optional(),
          cursor: string().optional(),
          pageSize: number().optional(),
        }),
      },
      async (ctx, input) => {
        const selected = selectAccounts(input.account);
        if (selected.length > 1) {
          throw new Error(
            "Multiple Plaid items are linked; specify the `account` label or item ID when listing transactions.",
          );
        }
        return transactionsPage(makePlaidCaller(ctx, selected[0].fields), {
          days: input.days,
          cursor: input.cursor,
          pageSize: input.pageSize,
        });
      },
    );

    const tools = router(
      { accounts, transactions },
      {
        title: "Plaid Read-Only",
        description:
          "Strictly read-only Plaid account balances and recent transactions for Everyindex and Directory.",
      },
    );
    return { tools };
  },
);
