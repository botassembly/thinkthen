import test from "node:test";
import assert from "node:assert/strict";
import { sdk } from "./support.js";
import { spawnSync } from "node:child_process";
import { fileURLToPath } from "node:url";

// Feature: while the next record is fetched the read waits for it, and return still ends the stream.
test("a pending input read lets the stream return and closes the source once", { timeout: 10000 }, async () => {
  let pulled = 0, returned = 0;
  let finishInput;
  const pendingInput = new Promise(resolve => { finishInput = resolve; });
  let inputEntered;
  const entered = new Promise(resolve => { inputEntered = resolve; });
  const input = {
    [Symbol.asyncIterator]() { return this; },
    next() {
      if (++pulled === 1) return Promise.resolve({ done: false, value: "first record" });
      inputEntered();
      return pendingInput;
    },
    return() { returned++; return Promise.resolve({ done: true }); },
  };
  const client = new sdk.Client({ backend: "stub", batch: 1 });
  const stream = client.decideStream("Ready?", input);
  try {
    let reading = stream.next();
    // The first row may come before the call asks for the second record; then read again.
    if (await Promise.race([entered.then(() => false), reading.then(() => true)])) {
      assert.equal((await reading).value.position, 1);
      reading = stream.next();
      await entered;
    }
    // A read waiting on the source ends with the stream.
    await stream.return();
    assert.equal(returned, 1);
    assert.equal((await reading).done, true);
    assert.equal((await stream.next()).done, true);
  } finally {
    finishInput({ done: true });
    await stream.return();
    await client.close();
  }
});

// Feature: each lazy stream owns independent bounded input and output.
test("100 concurrent async streams complete with ordered rows", { timeout: 30000 }, async () => {
  const client = new sdk.Client({ backend: "stub" });
  try {
    await Promise.all(Array.from({ length: 100 }, async (_, stream) => {
      async function* records() {
        for (let row = 0; row < 10; row++) yield { id: `${stream}:${row}`, body: "record" };
      }
      let count = 0;
      for await (const row of client.decideStream("Ready?", records())) {
        assert.equal(row.position, count + 1);
        assert.equal(row.id, `${stream}:${count++}`);
        assert.equal(row.status, "answered");
      }
      assert.equal(count, 10);
    }));
  } finally { await client.close(); }
});

const noThreadAudit = process.platform === "win32" && "the audit interposes pthread_create, which Windows threads never call";
// Feature: the add-on starts no thread of its own, however long the stream.
test("1000 rows start no addon thread", { skip: noThreadAudit }, () => {
  const audit = fileURLToPath(new URL("./thread-start-audit.py", import.meta.url));
  const result = spawnSync("python3", [audit], { encoding: "utf8" });
  assert.equal(result.status, 0, result.stdout + result.stderr);
  console.log(result.stdout.trim());
});
