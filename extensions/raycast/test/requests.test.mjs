import assert from "node:assert/strict";
import test from "node:test";
import { setImmediate as tick } from "node:timers/promises";
import { request } from "../src/requests.ts";

test("cleanup before debounce prevents launching a child", async (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const calls = [];
  const cancel = request(async () => calls.push("launched"), assert.fail, assert.fail, 200);
  t.mock.timers.tick(199);
  cancel();
  t.mock.timers.tick(200);
  await tick();
  assert.deepEqual(calls, []);
});

test("cleanup aborts in-flight work and discards late successes and errors", async () => {
  const results = [];
  const pending = Promise.withResolvers();
  const failed = Promise.withResolvers();
  const signals = [];
  const collect = (value) => results.push(value);
  const start = (promise) =>
    request(
      (signal) => {
        signals.push(signal);
        return promise;
      },
      collect,
      collect,
    );
  const first = start(pending.promise);
  first();
  const second = start(failed.promise);
  second();
  start(Promise.resolve("latest"));
  await tick();
  pending.resolve("old");
  failed.reject(new Error("stale"));
  await tick();
  assert.deepEqual(
    signals.map((s) => s.aborted),
    [true, true, false],
  );
  assert.deepEqual(results, ["latest"]);
});
