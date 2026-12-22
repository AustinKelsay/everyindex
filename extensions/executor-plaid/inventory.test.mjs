import test from "node:test";
import assert from "node:assert/strict";
import { accountsInventory, formatCurrency, transactionsPage } from "./inventory.ts";

test("formatCurrency handles USD, other ISO currencies, negatives, and nulls", () => {
  assert.equal(formatCurrency(1250.5, "USD"), "$1,250.50");
  assert.equal(formatCurrency(-42.1, "USD"), "-$42.10");
  assert.equal(formatCurrency(0, "USD"), "$0.00");
  assert.equal(formatCurrency(99, "EUR"), "99.00 EUR");
  assert.equal(formatCurrency(null, "USD"), null);
  assert.equal(formatCurrency(undefined, "USD"), null);
});

test("accountsInventory formats depository and credit accounts across items with exact total", async () => {
  const calls = [];
  const res = await accountsInventory(
    [
      {
        label: "Sample Bank",
        call: async (path, body) => {
          calls.push({ path, body });
          return {
            item: { item_id: "item_synth_1" },
            accounts: [
              {
                account_id: "acct_chk_1",
                name: "Primary Checking",
                official_name: "Sample Bank Total Checking",
                mask: "1234",
                type: "depository",
                subtype: "checking",
                balances: {
                  current: 2450.75,
                  available: 2400.0,
                  limit: null,
                  iso_currency_code: "USD",
                },
              },
              {
                account_id: "acct_cc_1",
                name: "Sapphire Card",
                mask: "5678",
                type: "credit",
                subtype: "credit card",
                balances: {
                  current: 412.3,
                  available: 9587.7,
                  limit: 10000,
                  iso_currency_code: "USD",
                },
              },
            ],
          };
        },
      },
    ],
    { sleep: async () => {} },
  );

  assert.equal(calls.length, 1);
  assert.equal(calls[0].path, "/accounts/get");
  assert.equal(res.total, 2);
  assert.equal(res.accounts.length, 2);
  assert.deepEqual(res.accounts[0], {
    id: "acct_chk_1",
    itemId: "item_synth_1",
    institution: "Sample Bank",
    name: "Primary Checking (••1234)",
    type: "depository",
    subtype: "checking",
    mask: "1234",
    currency: "USD",
    balance: "$2,450.75",
    available: "$2,400.00",
    limit: null,
    summary:
      "Sample Bank • Primary Checking (••1234) • checking • Balance: $2,450.75 • Available: $2,400.00",
  });
  assert.deepEqual(res.accounts[1], {
    id: "acct_cc_1",
    itemId: "item_synth_1",
    institution: "Sample Bank",
    name: "Sapphire Card (••5678)",
    type: "credit",
    subtype: "credit card",
    mask: "5678",
    currency: "USD",
    balance: "$412.30",
    available: "$9,587.70",
    limit: "$10,000.00",
    summary:
      "Sample Bank • Sapphire Card (••5678) • credit card • Balance: $412.30 • Available: $9,587.70 • Limit: $10,000.00",
  });
});

test("accountsInventory uses /accounts/balance/get when refreshBalances is true", async () => {
  const paths = [];
  await accountsInventory(
    [
      {
        label: "Sample Bank",
        call: async (path) => {
          paths.push(path);
          return { item: { item_id: "item_1" }, accounts: [] };
        },
      },
    ],
    { refreshBalances: true, sleep: async () => {} },
  );
  assert.deepEqual(paths, ["/accounts/balance/get"]);
});

test("transactionsPage paginates with cursor, formats inflow/outflow, and returns exact total", async () => {
  const calls = [];
  const call = async (path, body) => {
    calls.push({ path, body });
    const offset = body.options.offset;
    if (offset === 0) {
      return {
        total_transactions: 2,
        transactions: [
          {
            transaction_id: "tx_1",
            account_id: "acct_chk_1",
            date: "2026-12-20",
            name: "Corner Coffee",
            merchant_name: "Corner Coffee",
            amount: 6.5,
            iso_currency_code: "USD",
            pending: false,
            personal_finance_category: {
              primary: "FOOD_AND_DRINK",
              detailed: "FOOD_AND_DRINK_COFFEE",
            },
          },
        ],
      };
    }
    return {
      total_transactions: 2,
      transactions: [
        {
          transaction_id: "tx_2",
          account_id: "acct_chk_1",
          date: "2026-12-19",
          name: "Direct Deposit",
          merchant_name: null,
          amount: -1500.0,
          iso_currency_code: "USD",
          pending: true,
          personal_finance_category: {
            primary: "INCOME",
            detailed: "INCOME_WAGES",
          },
        },
      ],
    };
  };

  const now = new Date("2026-12-21T12:00:00Z");
  const page1 = await transactionsPage(call, { days: 30, pageSize: 1, now, sleep: async () => {} });
  assert.equal(calls[0].path, "/transactions/get");
  assert.equal(calls[0].body.start_date, "2026-11-21");
  assert.equal(calls[0].body.end_date, "2026-12-21");
  assert.equal(calls[0].body.options.offset, 0);
  assert.equal(calls[0].body.options.count, 1);
  assert.equal(page1.nextCursor, "1");
  assert.equal(page1.total, 2);
  assert.deepEqual(page1.transactions[0], {
    id: "tx_1",
    accountId: "acct_chk_1",
    date: "2026-12-20",
    name: "Corner Coffee",
    merchant: "Corner Coffee",
    amount: "$6.50",
    direction: "outflow",
    pending: "false",
    category: "FOOD_AND_DRINK / COFFEE",
    summary: "2026-12-20 • Corner Coffee • $6.50 (outflow) • FOOD_AND_DRINK / COFFEE",
  });

  const page2 = await transactionsPage(call, {
    days: 30,
    pageSize: 1,
    cursor: page1.nextCursor,
    now,
    sleep: async () => {},
  });
  assert.equal(calls[1].body.options.offset, 1);
  assert.equal(page2.nextCursor, null);
  assert.equal(page2.total, 2);
  assert.deepEqual(page2.transactions[0], {
    id: "tx_2",
    accountId: "acct_chk_1",
    date: "2026-12-19",
    name: "Direct Deposit",
    merchant: "Direct Deposit",
    amount: "$1,500.00",
    direction: "inflow",
    pending: "true",
    category: "INCOME / WAGES",
    summary: "2026-12-19 • Direct Deposit • $1,500.00 (inflow, pending) • INCOME / WAGES",
  });
});

test("Plaid error payloads, malformed responses, and invalid cursors are rejected", async () => {
  await assert.rejects(
    accountsInventory(
      [{ label: "Bank", call: async () => ({ error_code: "ITEM_LOGIN_REQUIRED", error_message: "Re-auth needed" }) }],
      { sleep: async () => {} },
    ),
    /ITEM_LOGIN_REQUIRED/,
  );
  await assert.rejects(
    accountsInventory([{ label: "Bank", call: async () => ({ accounts: [{ name: "No ID" }] }) }], {
      sleep: async () => {},
    }),
  );
  await assert.rejects(
    transactionsPage(async () => ({ transactions: [], total_transactions: 0 }), {
      cursor: "not-a-number",
      sleep: async () => {},
    }),
  );
  await assert.rejects(
    transactionsPage(async () => ({ transactions: [], total_transactions: 5 }), {
      cursor: "0",
      sleep: async () => {},
    }),
    /empty page before total_transactions/i,
  );
});

test("transient 429/503 responses are retried with backoff while 401 fails immediately", async () => {
  let attempts = 0;
  const delays = [];
  const res = await accountsInventory(
    [
      {
        label: "Bank",
        call: async () => {
          attempts += 1;
          if (attempts === 1) throw Object.assign(new Error("Rate limited"), { status: 429 });
          return {
            item: { item_id: "item_retry" },
            accounts: [
              {
                account_id: "acct_1",
                name: "Checking",
                type: "depository",
                subtype: "checking",
                balances: { current: 100, iso_currency_code: "USD" },
              },
            ],
          };
        },
      },
    ],
    { sleep: async (ms) => delays.push(ms) },
  );
  assert.equal(attempts, 2);
  assert.deepEqual(delays, [1000]);
  assert.equal(res.total, 1);

  let authAttempts = 0;
  await assert.rejects(
    accountsInventory(
      [
        {
          label: "Bank",
          call: async () => {
            authAttempts += 1;
            throw Object.assign(new Error("Unauthorized"), { status: 401 });
          },
        },
      ],
      { sleep: async () => {} },
    ),
  );
  assert.equal(authAttempts, 1);
});
