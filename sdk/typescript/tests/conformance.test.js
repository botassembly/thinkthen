import test from "node:test";
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { pathToFileURL } from "node:url";
import { setFlagsFromString } from "node:v8";
import { runInNewContext } from "node:vm";
import { sdk, backend } from "./support.js";
import { streamFor, expectedRows, hostValue, assertKept } from "./contract.js";
import { fixtureJson } from "./canonical.js";

const directory = new URL("../../../conformance/typed/", import.meta.url);
const manifest = JSON.parse(await readFile(new URL("manifest.json", directory), "utf8"));

// Feature: a filter over records made one at a time frees each record the call has settled, so it
// holds only the records in flight and the failed ones. Each record is an object the driver
// watches with a weak reference, counted after a forced collection.
setFlagsFromString("--expose-gc");
const collect = runInNewContext("gc");
for (const file of manifest.source_cases) {
  for (const selected of manifest.backends) {
    test(`source case: ${selected} ${file}`, async () => {
      const fixture = JSON.parse(await readFile(new URL(file, directory), "utf8"));
      const { source, expected } = fixture;
      const server = await backend({replies: fixture.replies});
      const client = new sdk.Client({...hostSettings({...manifest.client, ...fixture.client, backend: selected}), url: server.url, apiKey: "test-only"});
      const made = [];
      let peak = 0;
      // A turn of the loop first, so no reference read in this one keeps a record alive.
      const alive = async () => {
        await new Promise(resolve => setImmediate(resolve));
        collect();
        return made.filter(record => record.deref() !== undefined).length;
      };
      async function* records() {
        for (let n = 1; n <= source.count; n++) {
          peak = Math.max(peak, await alive());
          const empty = source.empty_every !== undefined && n % source.empty_every === source.empty_from;
          const record = {text: empty ? "" : source[n % 2 === 1 ? "odd" : "even"].replace("{n}", String(n))};
          made.push(new WeakRef(record));
          yield record;
        }
      }
      const kept = client.filter(fixture.request.question.question, records(), {field: "/text"});
      // Read in a function of its own, so its finished frame keeps no record alive for held_after.
      const read = async () => {
        let count = 0;
        try {
          for await (const item of kept) {
            assert.ok(item.text.startsWith("keep"), item.text);
            count++;
            peak = Math.max(peak, await alive());
          }
        } catch (error) {
          if (!(error instanceof sdk.FailedError)) throw error;
          assert.equal(error.code, expected.error);
          for (const row of error.rows) {
            assert.equal(row.item.text, expected.failed_item, `failed row ${row.position} record`);
            assert.match(String(row), new RegExp(`^failed: ${expected.error}: `));
          }
          return {count, failed: error.rows.map(row => row.position)};
        }
        return {count, failed: []};
      };
      let count, failed;
      try { ({count, failed} = await read()); }
      finally { await kept.return(); await client.close(); await server.close(); }
      assert.equal(count, expected.kept);
      assert.deepEqual(failed, expected.failed);
      assert.ok(peak <= expected.max_held, `${peak} records held at once`);
      assert.equal(await alive(), expected.held_after);
      console.log(`TypeScript source case ${file} on ${selected}: at most ${peak} held`);
    });
  }
}

// Feature: regenerated function contracts translate identically for both backend wires.
for (const file of manifest.cases) {
  for (const selected of manifest.backends) {
    test(`canonical typed rows: ${selected} ${file}`, async () => {
      const fixture = fixtureJson(await readFile(new URL(file, directory), "utf8"));
      const settings = {...manifest.client, ...fixture.client, backend: selected};
      const server = await backend({replies: fixture.replies});
      let client;
      const options = {...hostSettings(settings), url: server.url, apiKey: "test-only"};
      try {
        const name = fixture.request.question.function;
        const cancel = new AbortController();
        if (fixture.cancelled) cancel.abort();
        if (fixture.expected.error) {
          await assert.rejects(async () => {
            client = new sdk.Client(options);
            return streamFor(client, fixture.request, cancel.signal).toArray();
          },
            error => error instanceof sdk.ThinkThenError && error.code === fixture.expected.error
              && error.httpStatus === fixture.expected.http_status);
          assert.equal(await server.count(), fixture.requests);
          return;
        }
        client = new sdk.Client(options);
        if (name === "filter") {
          await assertKept(client, fixture, cancel.signal);
          assert.equal(await server.count(), fixture.requests);
          return;
        }
        const items = await streamFor(client, fixture.request, cancel.signal).toArray();
        const rows = items;
        const expected = expectedRows(fixture);
        assert.equal(rows.length, expected.length);
        for (const [index, row] of rows.entries()) {
          assert.equal(row.function, name);
          assertRow(row, expected[index], selected, settings.model);
          if (name === "rank") assert.deepEqual(row.item, fixture.request.records[row.position - 1]);

        }
        assert.equal(await server.count(), fixture.requests);
      } finally { await client?.close(); await server.close(); }
    });
  }
}
// Feature: a row prints the core's text, the same in every language; one shared case per function.
// A filter shows its records, so its failed rows print in the source cases above, and a form
// prints in answers.test.js.
const printedRows = {"decide-precision.json": [1, "true"], "choose-tie.json": [1, "z"],
  "tag-batching.json": [1, "billing\tshipping"], "score-weighted.json": [1, "0.8"], "rank-top-failures.json": [2, "1"],
  "find-unicode.json": [1, " 答🙂 "], "recognize-name.json": [1, "person: Ada (0..3)"], "relate-rounds.json": [1, "Ada --works_for--> Acme"]};
for (const [file, [position, text]] of Object.entries(printedRows)) {
  test(`printed row: ${file}`, async () => {
    const fixture = fixtureJson(await readFile(new URL(file, directory), "utf8"));
    const server = await backend({replies: fixture.replies});
    const client = new sdk.Client({...hostSettings({...manifest.client, ...fixture.client, backend: manifest.backends[0]}), url: server.url, apiKey: "test-only"});
    try {
      const row = (await streamFor(client, fixture.request).toArray()).find(row => row.position === position);
      assert.equal(String(row), text);
      assert.equal(`${row}`, text);
    } finally { await client.close(); await server.close(); }
  });
}
function assertRow(actual, expected, backend, model) {
  assert.equal(actual.source.backend, backend);
  assert.equal(actual.source.model, model);
  assert.equal(typeof actual.source.questionIdentity, "string");
  assert.deepEqual(normalize(hostValue(actual)), normalize(expected));
}
function normalize(value) {
  if (Array.isArray(value)) return value.map(normalize);
  if (value === null || typeof value !== "object") return value;
  return Object.fromEntries(Object.entries(value).flatMap(([key, child]) => {
    if (key === "message" && typeof value.code === "string") return [];
    if (key === "source" && child && "questionIdentity" in child) {
      child = Object.fromEntries(Object.entries(child).filter(([name]) => !["backend", "model", "questionIdentity", "service_identity"].includes(name)));
      if (!Object.keys(child).length) return [];
    }
    return [[key, normalize(child)]];
  }));
}
function hostSettings(settings) {
  const result = {...settings};
  if (settings.api_key !== undefined) { result.apiKey = settings.api_key; delete result.api_key; }
  if (settings.retry) result.retry = Object.fromEntries(Object.entries(settings.retry).map(([key, value]) => [({max_retries:"maxRetries", initial_backoff_ms:"initialBackoffMs", attempt_timeout_ms:"attemptTimeoutMs"})[key] ?? key, value]));
  return result;
}

// Admission cases run through installed public host boundaries. Question calls
// use a request envelope; settings use the host's camelCase option names.
const admissions = JSON.parse(await readFile(new URL("../../../conformance/public-contract/usage-admission.json", import.meta.url), "utf8"));
for (const fixture of admissions) {
  const route = {question: "projection: tagged question in public request envelope",
    toolbox: "direct: saved toolbox JSON", settings: "projection: camelCase retry options"}[fixture.boundary];
  test(`public admission: ${fixture.name} (${route})`, async () => {
    assert.ok(route, "every admission case must have a public route classification");
    assert.equal(fixture.kind, "admission");
    let client;
    try {
      const expected = fixture.boundary === "question"
        ? `request.${fixture.message}` : fixture.message;
      await assert.rejects(async () => {
        switch (fixture.boundary) {
          case "question":
            client = new sdk.Client({backend: "stub"});
            await streamFor(client, {question: fixture.input, records: []}).toArray();
            break;
          case "toolbox":
            // Saved JSON keeps evidence arrays invalid; typed questions accept paths.
            sdk.parseToolbox(JSON.stringify(fixture.input));
            break;
          case "settings":
            client = new sdk.Client(hostSettings(fixture.input));
            break;
          default: assert.fail(`unclassified admission boundary: ${fixture.boundary}`);
        }
      }, error => {
        assert.ok(error instanceof sdk.ThinkThenError);
        assert.equal(error.code, fixture.code);
        assert.equal(error.message, expected);
        assert.ok(!error.message.includes("secret-placeholder"));
        return true;
      });
    } finally { await client?.close(); }
  });
}

// Feature: a toolbox selection is refused in the library's code and words, as in every language.
const refusals = JSON.parse(await readFile(new URL("../../../conformance/public-contract/layer-refusals.json", import.meta.url), "utf8"));
for (const fixture of refusals.cases) {
  // TypeScript selects no enum-typed question, and reads forms and answers
  // through the library, so it raises no layer site itself.
  // A saved case reads its own toolbox through TypeScript's saved read.
  const applies = fixture.boundary !== "layer" && fixture.select.labels === undefined;
  test(`shared layer refusal: ${fixture.name}`, {skip: applies ? false : "TypeScript makes no such refusal itself"}, () => {
    const entries = Object.fromEntries(Object.entries(fixture.boundary === "saved" ? fixture.toolbox : refusals.toolbox).map(([name, question]) => [name, {question}]));
    assert.throws(() => new sdk.Toolbox(sdk.parseToolbox(JSON.stringify({entries})))[fixture.select.function](fixture.select.name), error => {
      assert.ok(error instanceof sdk.ThinkThenError);
      assert.equal(error.code, fixture.code);
      assert.equal(error.message, fixture.messages?.typescript ?? fixture.message);
      return true;
    });
  });
}

// Feature: canonical settings and saved execution options reach the public host API.
const optionsCases = JSON.parse(await readFile(new URL("../../../construction/options.json", import.meta.url), "utf8"));
for (const fixture of optionsCases) {
  test(`shared settings options: ${fixture.name}`, async () => {
    let client;
    try {
      const invoke = async () => {
        client = new sdk.Client(hostSettings(fixture.client));
        return streamFor(client, {...fixture.request, records: fixture.request.records ?? []}).toArray();
      };
      if (fixture.expected_error) {
        await assert.rejects(invoke, error => error instanceof sdk.ThinkThenError && error.code === fixture.expected_error);
      } else {
        const rows = await invoke();
        assert.deepEqual(hostValue(rows), hostValue(fixture.expected));
      }
    } finally { await client?.close(); }
  });
}

// Feature: the class the core names selects the public error type; the code is the core's text.
test("the core's class selects the public error type", async () => {
  const {nativeError} = await import(new URL("./bridge.js", pathToFileURL(process.env.THINKTHEN_NODE_PACKAGE)));
  const types = {usage: sdk.UsageError, setup: sdk.SetupError, backend: sdk.BackendError, record: sdk.FailedError,
    cancelled: sdk.CancelledError, internal: sdk.InternalError};
  for (const entry of sdk.describe().codes) {
    const error = nativeError(new Error(JSON.stringify({...entry, message: "fixture error"})));
    assert.equal(error.constructor, types[entry.class], entry.code);
    assert.equal(error.code, entry.code);
    assert.equal(error.message, "fixture error");
  }
});

// Feature: standalone single and streaming exports consume shared rows.
test("shared case through standalone exports", async () => {
  const fixture = fixtureJson(await readFile(new URL("decide-precision.json", directory), "utf8"));
  const server = await backend({replies: fixture.replies});
  const previous = process.env.THINKTHEN_BASE_URL;
  process.env.THINKTHEN_BASE_URL = server.url;
  try {
    const request = fixture.request;
    const single = await sdk.decide(request.question, request.records[0]);
    const rows = await sdk.decideStream(request.question, request.records).toArray();
    for (const row of [single, ...rows]) {
      assert.deepEqual(normalize(hostValue(row)), expectedRows(fixture)[0]);
    }
    assert.equal(await server.count(), fixture.requests * 2);
  } finally {
    if (previous === undefined) delete process.env.THINKTHEN_BASE_URL;
    else process.env.THINKTHEN_BASE_URL = previous;
    await server.close();
  }
});
