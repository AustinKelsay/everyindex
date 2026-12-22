import test from "node:test";
import assert from "node:assert/strict";
import { issuesPage } from "./inventory.ts";

test("Linear issuesPage formats issues, comments, labels, and keeps nextCursor across empty pages", async () => {
  const calls = [];
  const graphql = async (query, variables) => {
    calls.push({ query, variables });
    if (!variables.after) {
      return {
        data: {
          issues: {
            nodes: [],
            pageInfo: { hasNextPage: true, endCursor: "cur_2" },
          },
        },
      };
    }
    return {
      data: {
        issues: {
          nodes: [
            {
              id: "iss-uuid-1",
              identifier: "FIN-42",
              title: "Ship Linear connector",
              description: "Index issues and comments offline.",
              url: "https://linear.app/acme/issue/FIN-42",
              state: { name: "In Progress" },
              assignee: { name: "Maren" },
              creator: { name: "Soren" },
              team: { key: "FIN", name: "Finite" },
              labels: { nodes: [{ name: "connectors" }, { name: "v2" }] },
              comments: {
                nodes: [
                  { body: "Looks clean!", user: { name: "Linnea" } },
                ],
              },
            },
          ],
          pageInfo: { hasNextPage: false, endCursor: null },
        },
      },
    };
  };

  const first = await issuesPage(graphql, { pageSize: 50, sleep: async () => {} });
  assert.deepEqual(first, { issues: [], nextCursor: "cur_2" });
  assert.equal(calls[0].variables.first, 50);

  const second = await issuesPage(graphql, { cursor: first.nextCursor, pageSize: 50, sleep: async () => {} });
  assert.equal(calls[1].variables.after, "cur_2");
  assert.equal(second.nextCursor, null);
  assert.equal(second.issues.length, 1);
  assert.deepEqual(second.issues[0], {
    id: "iss-uuid-1",
    identifier: "FIN-42",
    title: "FIN-42 Ship Linear connector",
    status: "In Progress",
    author: "Maren",
    description: "Index issues and comments offline.",
    notes: "Team: Finite (FIN)\nLabels: connectors, v2\nLinnea: Looks clean!",
    url: "https://linear.app/acme/issue/FIN-42",
  });
});

test("GraphQL errors, invalid cursors, and missing IDs are rejected", async () => {
  for (const bad of [
    { errors: [{ message: "Invalid token" }] },
    { data: { issues: { nodes: [], pageInfo: { hasNextPage: true, endCursor: "" } } } },
    { data: { issues: { nodes: [{ identifier: "FIN-1", title: "No ID" }], pageInfo: { hasNextPage: false } } } },
  ]) {
    await assert.rejects(issuesPage(async () => bad, { sleep: async () => {} }));
  }
});

test("transient 429/503 responses are retried with backoff while 401 fails immediately", async () => {
  let attempts = 0;
  const delays = [];
  const res = await issuesPage(
    async () => {
      attempts += 1;
      if (attempts === 1) throw Object.assign(new Error("Rate limited"), { status: 429 });
      return {
        data: {
          issues: {
            nodes: [{ id: "u1", identifier: "FIN-7", title: "Recovered", url: "https://linear.app/acme/issue/FIN-7" }],
            pageInfo: { hasNextPage: false, endCursor: null },
          },
        },
      };
    },
    { sleep: async (ms) => delays.push(ms) },
  );
  assert.equal(attempts, 2);
  assert.deepEqual(delays, [1000]);
  assert.equal(res.issues[0].title, "FIN-7 Recovered");

  let authAttempts = 0;
  await assert.rejects(
    issuesPage(
      async () => {
        authAttempts += 1;
        throw Object.assign(new Error("Unauthorized"), { status: 401 });
      },
      { sleep: async () => {} },
    ),
  );
  assert.equal(authAttempts, 1);
});
