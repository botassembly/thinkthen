import test from "node:test";
import assert from "node:assert/strict";
import { mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { sdk, backend, caseFor } from "./support.js";

// Feature: an operation with no typed function reaches TypeScript through the general call.
test("the general call reads usage and describe, which have no typed function", async () => {
  const client = new sdk.Client({ backend: "stub" });
  try {
    await client.decide("Ready?", "evidence");
    const [usage] = await client.call({ operation: "usage" }).toArray();
    // A counter the typed getter also reads, so the general call is checked against it.
    assert.equal(BigInt(usage.attempts), client.usage.attempts);
    assert.equal(typeof usage.input_tokens, "object");
    const [described] = await client.call({ operation: "describe" }).toArray();
    // The core owns the list; the layer passes it on whole.
    assert.deepEqual(described, sdk.describe());
    assert(described.operations.length > 0);
  } finally { await client.close(); }
});

// Feature: an ask through the general call takes records from the request and from a stream.
test("an ask through the general call gives the rows a typed call gives", async () => {
  const client = new sdk.Client({ backend: "stub" });
  try {
    const request = { operation: "ask", question: { function: "decide", question: "Ready?" }, records: ["first"] };
    async function* more() { yield "second"; }
    const called = await client.call(request, more()).toArray();
    const typed = await client.decideStream("Ready?", ["first", "second"]).toArray();
    assert.deepEqual(called.map(row => row.position), [1, 2]);
    assert.deepEqual(called.map(row => row.answer), typed.map(row => row.answer));
    await assert.rejects(client.call({ operation: "no-such-operation" }).toArray(),
      error => error instanceof sdk.UsageError && typeof error.code === "string");
  } finally { await client.close(); }
});

// Feature: waiting for the core never blocks Node's thread, and abort and close return promptly.
test("timers fire while a read waits on the backend, and abort and close return", { timeout: 10000 }, async () => {
  const held = await backend(["--held", "body"]);
  const controller = new AbortController();
  const client = new sdk.Client({ backend: "systemone", url: held.url, apiKey: "test-only", batch: 1 });
  const stream = client.decideStream("Ready?", ["evidence"], { signal: controller.signal });
  const outcome = stream.next().then(value => ({ value }), error => ({ error }));
  /** Resolve after `count` more timer ticks, which only fire while Node's thread is free. */
  const ticks = count => new Promise(resolve => {
    let seen = 0;
    const timer = setInterval(() => { if (++seen === count) { clearInterval(timer); resolve(); } }, 5);
  });
  try {
    assert.equal(await held.event("arrived"), "arrived");
    // The read is waiting for a reply that never comes; ten ticks show the thread is free.
    await ticks(10);
    controller.abort("stop");
    const result = await outcome;
    assert(result.error instanceof sdk.CancelledError);
    assert.equal(await held.event("closed"), "closed");
    await client.close();
  } finally { await stream.return(); await client.close(); await held.close(); }
});

// Feature: an online experiment through the general call returns its report, and its client closes.
test("an online experiment on the stub returns its report and its client closes", { timeout: 60000 }, async () => {
  const folder = await mkdtemp(join(tmpdir(), "thinkthen-experiment-"));
  const cases = Array.from({ length: 40 }, (_, index) => index + 1);
  const lines = values => values.map(value => JSON.stringify(value) + "\n").join("");
  await writeFile(join(folder, "records.jsonl"), lines(cases.map(id => ({ id, text: `Parcel ${id}` }))));
  // The labels key the main question's meaning, as the review sheet writes it.
  const identity = "412d339ee3dcd74240cb3957a0c0813c09048b3387624d020454c8035678cb2c";
  await writeFile(join(folder, "labels.jsonl"), lines(cases.map(id => ({ case_id: id, question_identity: identity, gold: id % 2 === 0 }))));
  const spec = join(folder, "spec.json");
  await writeFile(spec, JSON.stringify({ main: "ready", field: "/text", records: "records.jsonl", labels: "labels.jsonl",
    questions: { ready: { function: "decide", question: "Is the parcel ready to ship?" }, checked: { function: "decide", question: "Was it checked?" } },
    split: { held_out: cases.slice(32) }, eval: "audit" }));
  const client = new sdk.Client({ backend: "stub" });
  try {
    // The experiment waits only for its own requests, so it returns, and so does the close.
    const [report] = await client.call({ operation: "experiment", action: "run", spec }).toArray();
    assert.equal(report.kind, "thinkthen.experiment/1");
    assert.deepEqual([report.asked, report.reused], [32, 0]);
  } finally { await client.close(); await rm(folder, { recursive: true, force: true }); }
});

// Feature: an array's records go in the request, so a slow reader does not split batches.
test("an array of 200 records takes exactly 10 requests of 20 however slowly rows are read", { timeout: 30000 }, async () => {
  const server = await backend(caseFor({}, [], [{ answer: { type: "noul", noul: 0.9 } }]));
  const client = new sdk.Client({ url: server.url, batch: 20 });
  const records = Array.from({ length: 200 }, (_, index) => `record ${index}`);
  let read = 0;
  try {
    for await (const row of client.decideStream("Ready?", records)) {
      assert.equal(row.item, records[row.position - 1]);
      // Longer than the core's 100 ms wait for more input, once per batch.
      if (read++ % 20 === 0) await new Promise(resolve => setTimeout(resolve, 150));
    }
    assert.equal(read, 200);
    assert.equal(await server.count(), 10);
  } finally { await client.close(); await server.close(); }
});

// Feature: each error class that reaches the layer arrives as its own type.
test("usage, setup, backend, record and cancelled errors each reach the caller as their type", async () => {
  const stub = new sdk.Client({ backend: "stub" });
  try {
    await assert.rejects(stub.call({ operation: "no-such-operation" }).toArray(), error => error instanceof sdk.UsageError);
    // A missing record fails that record alone.
    await assert.rejects(stub.decide("Ready?", null), error => error instanceof sdk.FailedError && error.code === "record.missing");
    const controller = new AbortController();
    controller.abort("stop");
    await assert.rejects(stub.decide("Ready?", "evidence", { signal: controller.signal }), error => error instanceof sdk.CancelledError);
  } finally { await stub.close(); }
  const failing = await backend(caseFor({}, [], [{ status: 503, body: { error: "unavailable" } }]));
  const key = process.env.THINKTHEN_API_KEY;
  try {
    const remote = new sdk.Client({ url: failing.url, retry: { maxRetries: 0 } });
    // A backend failure fails each record it held, as a row whose error the backend family names.
    await assert.rejects(remote.decide("Ready?", "evidence"),
      error => error instanceof sdk.FailedError && error.code.startsWith("backend.") && error.rows.length === 1);
    await remote.close();
    delete process.env.THINKTHEN_API_KEY;
    await assert.rejects(async () => {
      const keyless = new sdk.Client({ url: failing.url });
      try { await keyless.decide("Ready?", "evidence"); } finally { await keyless.close(); }
    }, error => error instanceof sdk.SetupError && error.code === "usage.key-missing");
  } finally { process.env.THINKTHEN_API_KEY = key; await failing.close(); }
});

// Feature: a refusal that ends the whole call is a BackendError, with no failed rows.
test("a backend 401 gives BackendError backend.status with no rows, scalar and stream", async () => {
  const refusing = await backend(caseFor({}, [], [{ status: 401, body: { error: "unauthorized" } }]));
  const client = new sdk.Client({ url: refusing.url, retry: { maxRetries: 0 } });
  const refused = error => error instanceof sdk.BackendError && error.code === "backend.status" && error.rows === undefined;
  try {
    await assert.rejects(client.decide("Ready?", "evidence"), refused);
    await assert.rejects(client.decideStream("Ready?", ["evidence"]).toArray(), refused);
  } finally { await client.close(); await refusing.close(); }
});

// Feature: a waiting stream holds none of libuv's pool threads, so Node's file and DNS work go on.
test("20 streams waiting on a held backend leave a file read under 50 ms", { timeout: 20000 }, async t => {
  const held = await backend(["--held", "body"]);
  const client = new sdk.Client({ backend: "systemone", url: held.url, apiKey: "test-only", batch: 1 });
  const controller = new AbortController();
  const streams = Array.from({ length: 20 }, () => client.decideStream("Ready?", ["evidence"], { signal: controller.signal }));
  const reads = streams.map(stream => stream.next().catch(error => error));
  try {
    // One request reaching the backend shows the streams are open and waiting on it.
    assert.equal(await held.event("arrived"), "arrived");
    const times = [];
    for (let index = 0; index < 5; index++) {
      const start = performance.now();
      await readFile(new URL(import.meta.url));
      times.push(performance.now() - start);
    }
    times.sort((a, b) => a - b);
    t.diagnostic(`file read with 20 streams waiting: median ${times[2].toFixed(2)} ms, slowest ${times[4].toFixed(2)} ms`);
    assert(times[2] < 50, `median file read took ${times[2].toFixed(1)} ms with 20 streams waiting`);
    controller.abort("stop");
    for (const read of await Promise.all(reads)) assert(read instanceof sdk.CancelledError);
  } finally { controller.abort("stop"); await client.close(); await held.close(); }
});
