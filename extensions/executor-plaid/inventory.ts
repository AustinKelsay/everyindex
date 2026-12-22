export interface PlaidBalances {
  readonly current?: number | null;
  readonly available?: number | null;
  readonly limit?: number | null;
  readonly iso_currency_code?: string | null;
  readonly unofficial_currency_code?: string | null;
}

export interface PlaidAccount {
  readonly account_id?: string | null;
  readonly name?: string | null;
  readonly official_name?: string | null;
  readonly mask?: string | null;
  readonly type?: string | null;
  readonly subtype?: string | null;
  readonly balances?: PlaidBalances | null;
}

export interface PlaidAccountsResponse {
  readonly accounts?: readonly PlaidAccount[] | null;
  readonly item?: { readonly item_id?: string | null } | null;
  readonly error_code?: string | null;
  readonly error_message?: string | null;
}

export interface PlaidTransaction {
  readonly transaction_id?: string | null;
  readonly account_id?: string | null;
  readonly date?: string | null;
  readonly name?: string | null;
  readonly merchant_name?: string | null;
  readonly amount?: number | null;
  readonly iso_currency_code?: string | null;
  readonly unofficial_currency_code?: string | null;
  readonly pending?: boolean | null;
  readonly personal_finance_category?: {
    readonly primary?: string | null;
    readonly detailed?: string | null;
  } | null;
  readonly category?: readonly string[] | null;
}

export interface PlaidTransactionsResponse {
  readonly transactions?: readonly PlaidTransaction[] | null;
  readonly total_transactions?: number | null;
  readonly error_code?: string | null;
  readonly error_message?: string | null;
}

export type PlaidCall = <T>(path: string, body: Record<string, unknown>) => Promise<T>;

export interface PlaidItemCaller {
  readonly label?: string;
  readonly call: PlaidCall;
}

export interface AccountsOptions {
  readonly refreshBalances?: boolean;
  readonly sleep?: (ms: number) => Promise<void>;
}

export interface TransactionsOptions {
  readonly days?: number;
  readonly cursor?: string;
  readonly pageSize?: number;
  readonly now?: Date;
  readonly sleep?: (ms: number) => Promise<void>;
}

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

function checkPlaidPayload(payload: { error_code?: string | null; error_message?: string | null } | null | undefined) {
  if (!payload || typeof payload !== "object") {
    throw new Error("Malformed Plaid response");
  }
  if (payload.error_code) {
    const detail = payload.error_message ? `: ${payload.error_message}` : "";
    throw new Error(`Plaid error ${payload.error_code}${detail}`);
  }
}

export function formatCurrency(amount: number | null | undefined, currency?: string | null): string | null {
  if (amount === null || amount === undefined || !Number.isFinite(amount)) {
    return null;
  }
  const code = (currency ?? "USD").trim().toUpperCase() || "USD";
  const neg = amount < 0;
  const abs = Math.abs(amount);
  const formatted = abs.toLocaleString("en-US", {
    minimumFractionDigits: 2,
    maximumFractionDigits: 2,
  });
  if (code === "USD") {
    return `${neg ? "-" : ""}$${formatted}`;
  }
  return `${neg ? "-" : ""}${formatted} ${code}`;
}

function formatDateUtc(d: Date): string {
  const y = d.getUTCFullYear();
  const m = String(d.getUTCMonth() + 1).padStart(2, "0");
  const day = String(d.getUTCDate()).padStart(2, "0");
  return `${y}-${m}-${day}`;
}

function formatCategory(tx: PlaidTransaction): string {
  const primary = (tx.personal_finance_category?.primary ?? "").trim();
  const detailed = (tx.personal_finance_category?.detailed ?? "").trim();
  if (primary) {
    const suffix = detailed.startsWith(`${primary}_`) ? detailed.slice(primary.length + 1) : detailed;
    return suffix && suffix !== primary ? `${primary} / ${suffix}` : primary;
  }
  const legacy = (tx.category ?? []).map((c) => c.trim()).filter(Boolean);
  return legacy.join(" / ");
}

export async function accountsInventory(
  items: readonly PlaidItemCaller[],
  options: AccountsOptions = {},
) {
  const sleep = options.sleep ?? ((ms: number) => new Promise<void>((resolve) => setTimeout(resolve, ms)));
  const endpoint = options.refreshBalances ? "/accounts/balance/get" : "/accounts/get";
  const accounts = [];

  for (const item of items) {
    const response = await withRetry(
      () => item.call<PlaidAccountsResponse>(endpoint, {}),
      sleep,
    );
    checkPlaidPayload(response);
    if (!Array.isArray(response.accounts)) {
      throw new Error("Malformed Plaid accounts response");
    }
    const itemId = (response.item?.item_id ?? "").trim();
    const institution = (item.label ?? "").trim() || itemId || "Plaid";

    for (const acct of response.accounts) {
      if (!acct?.account_id || typeof acct.account_id !== "string") {
        throw new Error("Missing Plaid account_id");
      }
      const mask = (acct.mask ?? "").trim();
      const baseName = (acct.name ?? acct.official_name ?? "").trim() || acct.account_id;
      const name = mask ? `${baseName} (••${mask})` : baseName;
      const type = (acct.type ?? "").trim();
      const subtype = (acct.subtype ?? "").trim();
      const currency = (
        acct.balances?.iso_currency_code ??
        acct.balances?.unofficial_currency_code ??
        "USD"
      ).trim().toUpperCase();
      const balance = formatCurrency(acct.balances?.current, currency);
      const available = formatCurrency(acct.balances?.available, currency);
      const limit = formatCurrency(acct.balances?.limit, currency);

      const parts = [institution, name];
      if (subtype || type) parts.push(subtype || type);
      if (balance !== null) parts.push(`Balance: ${balance}`);
      if (available !== null) parts.push(`Available: ${available}`);
      if (limit !== null) parts.push(`Limit: ${limit}`);

      accounts.push({
        id: acct.account_id,
        itemId,
        institution,
        name,
        type,
        subtype,
        mask,
        currency,
        balance,
        available,
        limit,
        summary: parts.join(" • "),
      });
    }
  }

  return {
    accounts,
    total: accounts.length,
  };
}

export async function transactionsPage(
  call: PlaidCall,
  options: TransactionsOptions = {},
) {
  const sleep = options.sleep ?? ((ms: number) => new Promise<void>((resolve) => setTimeout(resolve, ms)));
  const days = Math.min(Math.max(Math.trunc(options.days ?? 90), 1), 730);
  const count = Math.min(Math.max(Math.trunc(options.pageSize ?? 100), 1), 500);

  let offset = 0;
  if (options.cursor !== undefined && options.cursor !== "") {
    if (!/^\d+$/.test(options.cursor)) {
      throw new Error("Invalid Plaid transactions cursor");
    }
    offset = Number.parseInt(options.cursor, 10);
  }

  const endDate = options.now ? new Date(options.now.getTime()) : new Date();
  const startDate = new Date(endDate.getTime() - days * 86_400_000);

  const response = await withRetry(
    () =>
      call<PlaidTransactionsResponse>("/transactions/get", {
        start_date: formatDateUtc(startDate),
        end_date: formatDateUtc(endDate),
        options: { count, offset },
      }),
    sleep,
  );
  checkPlaidPayload(response);
  if (!Array.isArray(response.transactions) || typeof response.total_transactions !== "number") {
    throw new Error("Malformed Plaid transactions response");
  }
  const total = response.total_transactions;
  if (response.transactions.length === 0 && offset < total) {
    throw new Error("Plaid returned an empty page before total_transactions was reached");
  }

  const transactions = response.transactions.map((tx) => {
    if (!tx?.transaction_id || typeof tx.transaction_id !== "string") {
      throw new Error("Missing Plaid transaction_id");
    }
    const date = (tx.date ?? "").trim();
    const rawName = (tx.name ?? "").trim();
    const merchant = (tx.merchant_name ?? "").trim() || rawName || "(unnamed transaction)";
    const name = rawName || merchant;
    const currency = (tx.iso_currency_code ?? tx.unofficial_currency_code ?? "USD").trim().toUpperCase();
    const rawAmount = typeof tx.amount === "number" && Number.isFinite(tx.amount) ? tx.amount : 0;
    const direction = rawAmount < 0 ? "inflow" : "outflow";
    const amount = formatCurrency(Math.abs(rawAmount), currency) ?? "$0.00";
    const pending = tx.pending ? "true" : "false";
    const category = formatCategory(tx);

    const statusTag = tx.pending ? `${direction}, pending` : direction;
    const summaryParts = [date || "(no date)", merchant, `${amount} (${statusTag})`];
    if (category) summaryParts.push(category);

    return {
      id: tx.transaction_id,
      accountId: (tx.account_id ?? "").trim(),
      date,
      name,
      merchant,
      amount,
      direction,
      pending,
      category,
      summary: summaryParts.join(" • "),
    };
  });

  const nextOffset = offset + transactions.length;
  return {
    transactions,
    nextCursor: nextOffset < total ? String(nextOffset) : null,
    total,
  };
}
