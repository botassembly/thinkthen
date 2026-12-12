// @ts-check
import { layerError, loadNative, nativeError, encode, encodeRecord, report, snapshot } from "./bridge.js";
import { readFile } from "node:fs/promises";
import { stream } from "./stream.js";
import { resultPromise, keptRecords, result, FailedError } from "./answers.js";
export { NoAnswerError, UnsureError, FailedError } from "./answers.js";
export { ThinkThenError, UsageError, SetupError, BackendError, InternalError, CancelledError } from "./bridge.js";
/** @typedef {import('./index.d.ts').RecordInput} RecordInput */
/** @typedef {import('./index.d.ts').Records} Records */
/** @typedef {import('./index.d.ts').CallOptions} CallOptions */
/** @typedef {import('./index.d.ts').RowStream<unknown>} Stream */
/** @param {unknown} value @returns {unknown} */
function pointer(value) {
  return Array.isArray(value) ? value.length === 0 ? "" : "/" + value.map(part => String(part).replaceAll("~", "~0").replaceAll("/", "~1")).join("/") : value;
}
/** @param {object} value @param {Readonly<Record<string, string>>} names @returns {Record<string, unknown>} */
function rename(value, names) {
  /** @type {Record<string, unknown>} */ const result = {};
  for (const [key, child] of Object.entries(value)) result[names[key] ?? key] = /** @type {unknown} */(child);
  return result;
}
/** The retry policy in the core's names; any other value goes as given, for the core to refuse. @param {unknown} retry @param {Readonly<Record<string, string>>} names @returns {unknown} */
function retryOption(retry, names) { return retry !== null && typeof retry === "object" ? rename(retry, names) : retry; }
/** @param {unknown} value @returns {unknown} */
function wireQuestion(value) {
  if (!value || typeof value !== "object") return value;
  /** @type {Record<string, unknown>} */ const fields = Object.fromEntries(Object.entries(value).map(([key, child]) => [key, key === "field" ? pointer(child) : child]));
  if (Object.hasOwn(fields, "yesMeans")) { fields.yes_means = fields.yesMeans; delete fields.yesMeans; }
  if (Object.hasOwn(fields, "noMeans")) { fields.no_means = fields.noMeans; delete fields.noMeans; }
  const descriptions = fields.descriptions;
  if (descriptions !== null && typeof descriptions === "object" && !Array.isArray(descriptions)) {
    const slot = fields.function === "choose" ? "choices" : fields.function === "tag" ? "labels" : "levels";
    const labels = fields[slot];
    if (Array.isArray(labels)) {
      fields[slot] = labels.map((/** @type {unknown} */ label) => typeof label === "string" && Object.hasOwn(descriptions, label)
        ? {name: label, description: /** @type {unknown} */(Reflect.get(descriptions, label))} : label);
      // Leave unsupported keys for the shared engine to refuse rather than drop them.
      if (Object.keys(descriptions).every(label => labels.includes(label))) delete fields.descriptions;
    }
  }
  if (fields.questions && typeof fields.questions === "object") fields.questions = Object.fromEntries(Object.entries(fields.questions).map(([key, child]) => [key, wireQuestion(child)]));
  return fields;
}
/** @template {import('./index.d.ts').ToolboxDefinitions} T @param {T} value @returns {import('./index.d.ts').DeepReadonly<T>} */
export function defineToolbox(value) { return /** @type {import('./index.d.ts').DeepReadonly<T>} */(snapshot(value, "usage.question")); }

/** Saved questions as the library writes them, in TypeScript's spelling.
 * @param {unknown} questions @returns {import('./index.d.ts').ToolboxDefinitions} */
function hostQuestions(questions) {
  const entries = Object.entries(/** @type {Record<string, Record<string, unknown>>} */(questions)).map(([name, question]) => {
    const fields = {...question};
    if (Object.hasOwn(fields, "yes_means")) { fields.yesMeans = fields.yes_means; delete fields.yes_means; }
    if (Object.hasOwn(fields, "no_means")) { fields.noMeans = fields.no_means; delete fields.no_means; }
    for (const slot of ["choices", "labels", "levels"]) {
      if (!Array.isArray(fields[slot])) continue;
      /** @type {[string, unknown][]} */ const descriptions = [];
      fields[slot] = fields[slot].map((/** @type {unknown} */ option) => {
        if (option === null || typeof option !== "object" || !("name" in option)) return option;
        if ("description" in option && typeof option.name === "string") descriptions.push([option.name, option.description]);
        return option.name;
      });
      if (descriptions.length) fields.descriptions = Object.fromEntries(descriptions);
    }
    return [name, fields];
  });
  return /** @type {import('./index.d.ts').ToolboxDefinitions} */(snapshot(Object.fromEntries(entries), "usage.question"));
}
/** @param {object} request @returns {{questions: unknown, saved?: string}} */
function toolbox(request) { return /** @type {{questions: unknown, saved?: string}} */(report({operation: "toolbox", ...request})); }
/** @param {import('./index.d.ts').ToolboxDefinitions} definitions @param {boolean} save */
function writeToolbox(definitions, save) {
  /** @type {unknown} */ let questions;
  try { questions = Object.fromEntries(Object.entries(definitions).map(([name, question]) => [name, wireQuestion(snapshot(question, "usage.question"))])); }
  catch (error) { throw nativeError(error); }
  return toolbox({questions, save});
}

/** @param {string} json @returns {import('./index.d.ts').ToolboxDefinitions} */
export function parseToolbox(json) { return hostQuestions(toolbox({saved: json}).questions); }
/** @param {import('./index.d.ts').ToolboxDefinitions} definitions @returns {string} */
export function serializeToolbox(definitions) { return /** @type {string} */(writeToolbox(definitions, true).saved); }

/** @type {Client | undefined} */
let defaultClient;
/** @returns {Client} */
function sharedClient() { return defaultClient ??= new Client(); }

/** Saved questions admitted by the engine, with typed function-specific lookups. */
export class Toolbox {
  /** The questions as the library admitted them. @type {unknown} */ #questions;
  /** @param {import('./index.d.ts').ToolboxDefinitions} definitions */
  constructor(definitions) { this.#questions = writeToolbox(definitions, false).questions; }
  /** @param {string | URL} path */
  static async load(path) { return new Toolbox(parseToolbox(await readFile(path, "utf8"))); }
  /** @param {string} name @param {string} expected */
  #question(name, expected) {
    // The library selects, so a missing name or another function is refused in its words.
    const selected = toolbox({questions: this.#questions, save: false, select: {name, function: expected}}).questions;
    return hostQuestions(selected)[name];
  }
  /** @param {string} name */
  decide(name) { return /** @type {import("./index.d.ts").DecideQuestion} */(this.#question(name, "decide")); }
  /** @param {string} name */
  choose(name) { return /** @type {import("./index.d.ts").ChooseQuestion} */(this.#question(name, "choose")); }
  /** @param {string} name */
  tag(name) { return /** @type {import("./index.d.ts").TagQuestion} */(this.#question(name, "tag")); }
  /** @param {string} name */
  score(name) { return /** @type {import("./index.d.ts").ScoreQuestion} */(this.#question(name, "score")); }
  /** @param {string} name */
  filter(name) { return /** @type {import("./index.d.ts").FilterQuestion} */(this.#question(name, "filter")); }
  /** @param {string} name */
  rank(name) { return /** @type {import("./index.d.ts").RankQuestion} */(this.#question(name, "rank")); }
  /** @param {string} name */
  find(name) { return /** @type {import("./index.d.ts").FindQuestion} */(this.#question(name, "find")); }
  /** @param {string} name */
  recognize(name) { return /** @type {import("./index.d.ts").RecognizeQuestion} */(this.#question(name, "recognize")); }
  /** @param {string} name */
  relate(name) { return /** @type {import("./index.d.ts").RelateQuestion} */(this.#question(name, "relate")); }
}

/** @param {unknown} usage @returns {import('./index.d.ts').Usage} */
function hostUsage(usage) {
  const value = /** @type {Record<string, number | bigint> & {input_tokens: {reported: number | bigint | null, unknown_attempts: number | bigint}, output_tokens: {reported: number | bigint | null, unknown_attempts: number | bigint}}} */(usage);
  const exact = (/** @type {number | bigint | undefined} */ count) => BigInt(count ?? 0);
  const tokens = (/** @type {{reported: number | bigint | null, unknown_attempts: number | bigint}} */ token) => Object.freeze({reported: token.reported === null ? null : BigInt(token.reported), unknownAttempts: BigInt(token.unknown_attempts)});
  return Object.freeze({attempts: exact(value.attempts), responses: exact(value.responses), statusRetries: exact(value.status_retries), connectionRetries: exact(value.connection_retries), requestBodyBytes: exact(value.request_body_bytes), activeAttempts: exact(value.active_attempts), activeCalls: exact(value.active_calls), inputTokens: tokens(value.input_tokens), outputTokens: tokens(value.output_tokens)});
}

/**
 * Put the records of a plain array in the request, so the core reads them as
 * one held input and fills every batch; records sent one at a time are a
 * stream, whose batches go out part-filled when the caller is slow between
 * rows. The request is admitted first, so a refused one reads no record. An
 * array with its own iterator, and a record that will not encode or carries
 * an exact id, are sent as they come.
 * @param {string} request @param {unknown} records @param {AbortSignal | undefined} signal
 * @returns {{request: string, held: import('./answers.js').Original[]} | null | undefined} null when aborted while reading
 */
function carry(request, records, signal) {
  if (!Array.isArray(records) || !request.endsWith("}")) return undefined;
  // The core checks the request, running nothing, and refuses it as opening it would.
  /** @type {import('./bridge.js').NativeCall} */ let check;
  try { check = loadNative().call(`{"operation":"admit","request":${request}}`); }
  catch (error) { throw nativeError(error); }
  try { check.receiveNow(); } finally { check.close(); }
  const array = /** @type {unknown[]} */(records);
  if (Object.getPrototypeOf(array) !== Array.prototype || Object.hasOwn(array, Symbol.iterator) || Object.hasOwn(array, Symbol.asyncIterator)) return undefined;
  /** @type {string[]} */ const parts = [];
  /** @type {import('./answers.js').Original[]} */ const held = [];
  for (let index = 0; index < array.length; index++) {
    const item = /** @type {import('./index.d.ts').RecordInput} */(array[index]);
    if (signal?.aborted) return null;
    const {text, isText, exactId} = encodeRecord(item);
    if (text === undefined || exactId) return undefined;
    parts.push(isText ? JSON.stringify(text) : text);
    held.push({item, exactId});
  }
  return {request: `${request.slice(0, -1)}${request === "{}" ? "" : ","}"records":[${parts.join(",")}]}`, held};
}

export class Client {
  /** @type {import('./bridge.js').NativeClient} */ #client;
  /** @type {Set<Stream>} */ #calls = new Set();
  /** @type {Promise<void> | undefined} */ #closing;
  /** @type {import('./index.d.ts').Usage | undefined} */ #finalUsage;
  /** @param {import('./index.d.ts').ClientOptions} [options] */
  constructor(options = {}) {
    const native = loadNative();
    /** @type {string} */ let settings;
    try {
      const { apiKey, retry, maxRequests, ...fields } = /** @type {import('./index.d.ts').ClientOptions} */(snapshot(options, "usage.settings"));
      const names = { maxRetries: "max_retries", initialBackoffMs: "initial_backoff_ms", attemptTimeoutMs: "attempt_timeout_ms" };
      settings = encode({ ...fields, ...(maxRequests == null ? {} : {max_requests: maxRequests}), ...(apiKey === undefined ? {} : {api_key: apiKey}),
        ...(retry === undefined ? {} : {retry: retryOption(retry, names)}) }, "usage.settings");
    } catch (error) { throw nativeError(error); }
    try { this.#client = new native.NativeClient(settings); }
    catch (error) { throw nativeError(error); }
  }
  close() {
    this.#closing ??= Promise.allSettled([...this.#calls].map(call => call.return())).then(async results => {
      // Usage once every call has ended, read off Node's thread.
      const [settled] = await stream(() => this.#client.call(JSON.stringify({operation: "usage", settled: true})), undefined, {release: () => Promise.resolve()}).toArray();
      this.#finalUsage = hostUsage(settled);
      const failed = results.find(result => result.status === "rejected");
      if (failed?.status === "rejected") throw failed.reason;
    });
    return this.#closing;
  }
  /** Copy cumulative client usage; counters remain exact bigint values. */
  get usage() { return this.#finalUsage ?? hostUsage(report({operation: "usage"}, this.#client)); }
  async [Symbol.asyncDispose]() { await this.close(); }
  /**
   * Open a general call, refusing it once the client is closing.
   * @param {(() => string) | Error} request the request's JSON text, or the error writing it
   * @param {Iterable<unknown> | AsyncIterable<unknown> | undefined} records @param {AbortSignal | undefined} signal
   * @param {Omit<import('./stream.js').Options, "release" | "signal"> & {inline?: boolean}} options @returns {Stream}
   */
  #open(request, records, signal, options) {
    /** @type {Stream | undefined} */ let opened;
    const {inline = true, ...rest} = options;
    const release = () => { if (opened) this.#calls.delete(opened); return Promise.resolve(); };
    opened = stream(hold => {
      if (this.#closing) layerError("usage.closed");
      if (request instanceof Error) throw request;
      const text = request();
      const carried = inline ? carry(text, records, signal) : undefined;
      if (carried === null) return undefined;
      if (carried === undefined) return this.#client.call(text);
      hold(carried.held);
      return this.#client.call(carried.request);
    }, records, {...rest, release, ...(signal === undefined ? {} : {signal})});
    if (!this.#closing) this.#calls.add(opened);
    return opened;
  }
  /**
   * Run any operation the core offers, from a request naming it; each result comes back as plain JSON values.
   * @param {object} request @param {Records} [records] @param {{signal?: AbortSignal}} [options] @returns {Stream}
   */
  call(request, records, options = {}) {
    /** @type {string | Error} */ let text;
    try { text = encode(request, "usage.argument"); } catch (error) { text = /** @type {Error} */(nativeError(error)); }
    const value = /** @type {unknown} */(request);
    // Only an ask without records of its own takes an array's records into its request.
    const ask = typeof value === "object" && value !== null && "operation" in value && value.operation === "ask" && !("records" in value) && !("image_records" in value);
    return this.#open(typeof text === "string" ? () => text : text, records, options.signal, {result: value => value, inline: ask});
  }
  /** @param {string} name @param {unknown} question @param {Records} records @param {CallOptions & object} [options] @returns {Stream} */
  #stream(name, question, records, options = {}) {
    /** @type {string | Error} */ let request;
    const {signal, ...fields} = options;
    try {
      if (typeof records === "string") layerError("usage.record-kind");
      const executionName = fields.name; delete fields.name;
      // Plain JavaScript can pass another function's question or a function option; the call runs only its own,
      // and refuses the question with the code every language gives.
      const other = (/** @type {unknown} */ value) => value !== null && typeof value === "object" && "function" in value && value.function !== name;
      if (other(fields) || name !== "annotate" && other(question)) layerError("usage.function");
      const slot = name === "recognize" ? "kinds" : name === "relate" ? "rules" : name === "annotate" ? "questions" : "question";
      const definition = name !== "annotate" && question !== null && typeof question === "object" && "function" in question
        ? {...question, ...fields} : {function: name, [slot]: question, ...fields};
      request = encode({ operation: "ask", question: wireQuestion(snapshot(definition, "usage.question")),
        ...(executionName === undefined ? {} : {name: executionName}), ...(name === "filter" ? {kept_and_failed: true} : {}) }, "usage.question");
    } catch (error) { request = /** @type {Error} */(nativeError(error)); }
    const text = request;
    return this.#open(typeof text === "string" ? () => text : text, records, signal,
      {result, kept: name === "filter"});
  }
  /** @param {string} name @param {unknown} question @param {RecordInput} record @param {CallOptions} [options] @returns {Promise<import("./index.d.ts").AnyRow>} */
  #single(name, question, record, options) {
    const row = (async () => {
      /** @type {boolean} */ let collection;
      try { collection = Array.isArray(record) || record !== null && typeof record === "object" && (Symbol.iterator in record || Symbol.asyncIterator in record); }
      catch { collection = true; }
      if (collection) layerError("usage.record-kind", name);
      const call = this.#stream(name, question, [record], options);
      try {
        const result = /** @type {import('./index.d.ts').AnyRow} */((await call.toArray())[0]);
        if (result.status === "failed") throw new FailedError([result]);
        return result;
      }
      finally { await call.return(); }
    })();
    return resultPromise(row);
  }
  /** @type {typeof import("./index.d.ts").decide} */
  decide = /** @type {typeof import("./index.d.ts").decide} */((q, r, o) => this.#single("decide", q, r, o));
  /** @type {typeof import("./index.d.ts").decideStream} */
  decideStream = /** @type {typeof import("./index.d.ts").decideStream} */((q, r, o) => this.#stream("decide", q, r, o));
  /** @type {typeof import("./index.d.ts").choose} */
  choose = /** @type {typeof import("./index.d.ts").choose} */((q, r, o) => this.#single("choose", q, r, o));
  /** @type {typeof import("./index.d.ts").chooseStream} */
  chooseStream = /** @type {typeof import("./index.d.ts").chooseStream} */((q, r, o) => this.#stream("choose", q, r, o));
  /** @type {typeof import("./index.d.ts").tag} */
  tag = /** @type {typeof import("./index.d.ts").tag} */((q, r, o) => this.#single("tag", q, r, o));
  /** @type {typeof import("./index.d.ts").tagStream} */
  tagStream = /** @type {typeof import("./index.d.ts").tagStream} */((q, r, o) => this.#stream("tag", q, r, o));
  /** @type {typeof import("./index.d.ts").score} */
  score = /** @type {typeof import("./index.d.ts").score} */((q, r, o) => this.#single("score", q, r, o));
  /** @type {typeof import("./index.d.ts").scoreStream} */
  scoreStream = /** @type {typeof import("./index.d.ts").scoreStream} */((q, r, o) => this.#stream("score", q, r, o));
  /** @type {typeof import("./index.d.ts").find} */
  find = /** @type {typeof import("./index.d.ts").find} */((q, r, o) => this.#single("find", q, r, o));
  /** @type {typeof import("./index.d.ts").findStream} */
  findStream = /** @type {typeof import("./index.d.ts").findStream} */((q, r, o) => this.#stream("find", q, r, o));
  /** @type {typeof import("./index.d.ts").recognize} */
  recognize = /** @type {typeof import("./index.d.ts").recognize} */((r, o) => this.#single("recognize", undefined, r, o));
  /** @type {typeof import("./index.d.ts").recognizeStream} */
  recognizeStream = /** @type {typeof import("./index.d.ts").recognizeStream} */((r, o) => this.#stream("recognize", undefined, r, o));
  /** @type {typeof import("./index.d.ts").relate} */
  relate = /** @type {typeof import("./index.d.ts").relate} */((r, o) => this.#single("relate", undefined, r, o));
  /** @type {typeof import("./index.d.ts").relateStream} */
  relateStream = /** @type {typeof import("./index.d.ts").relateStream} */((r, o) => this.#stream("relate", undefined, r, o));
  /** @type {typeof import("./index.d.ts").annotate} */
  annotate = /** @type {typeof import("./index.d.ts").annotate} */((q, r, o) => this.#single("annotate", q, r, o));
  /** @type {typeof import("./index.d.ts").annotateStream} */
  annotateStream = /** @type {typeof import("./index.d.ts").annotateStream} */((q, r, o) => this.#stream("annotate", q, r, o));
  /** @type {typeof import("./index.d.ts").filter} */
  filter = /** @type {typeof import("./index.d.ts").filter} */((q, r, o) => keptRecords(/** @type {import('./index.d.ts').RowStream<import('./index.d.ts').FilterRow>} */(this.#stream("filter", q, r, o))));
  /** @type {typeof import("./index.d.ts").rank} */
  rank = /** @type {typeof import("./index.d.ts").rank} */((q, r, o) => this.#stream("rank", q, r, o));
}
/** @param {(client: Client) => Promise<import('./index.d.ts').AnyRow>} call @returns {Promise<import('./index.d.ts').AnyRow>} */
function standaloneSingle(call) {
  try { return call(sharedClient()); }
  catch (error) {
    const failure = /** @type {Error} */(nativeError(error));
    return resultPromise(Promise.reject(failure));
  }
}
/** @param {(client: Client) => Stream} call @returns {Stream} */
function standaloneStream(call) {
  /** @type {Stream | undefined} */ let result;
  /** @type {(() => never) | undefined} */ let rejection;
  try { result = call(sharedClient()); }
  catch (error) { rejection = () => { throw error; }; }
  return {
    [Symbol.asyncIterator]() { return this; },
    async next() {
      const reject = rejection; rejection = undefined;
      reject?.();
      return result ? result.next() : {done: true, value: undefined};
    },
    async return() { rejection = undefined; return result ? result.return() : {done: true, value: undefined}; },
    async [Symbol.asyncDispose]() { await this.return(); },
    async toArray() { const rows = []; for await (const row of this) rows.push(row); return rows; },
  };
}
/** @type {typeof import("./index.d.ts").decide} */
export const decide = /** @type {typeof import("./index.d.ts").decide} */((q, r, o) => standaloneSingle(client => (/** @type {(q: unknown, r: RecordInput, o?: CallOptions) => Promise<import("./index.d.ts").AnyRow>} */(client.decide))(q, r, o)));
/** @type {typeof import("./index.d.ts").decideStream} */
export const decideStream = /** @type {typeof import("./index.d.ts").decideStream} */((q, r, o) => standaloneStream(client => (/** @type {(q: unknown, r: Records, o?: CallOptions) => Stream} */(client.decideStream))(q, r, o)));
/** @type {typeof import("./index.d.ts").choose} */
export const choose = /** @type {typeof import("./index.d.ts").choose} */((q, r, o) => standaloneSingle(client => (/** @type {(q: unknown, r: RecordInput, o?: CallOptions) => Promise<import("./index.d.ts").AnyRow>} */(client.choose))(q, r, o)));
/** @type {typeof import("./index.d.ts").chooseStream} */
export const chooseStream = /** @type {typeof import("./index.d.ts").chooseStream} */((q, r, o) => standaloneStream(client => (/** @type {(q: unknown, r: Records, o?: CallOptions) => Stream} */(client.chooseStream))(q, r, o)));
/** @type {typeof import("./index.d.ts").tag} */
export const tag = /** @type {typeof import("./index.d.ts").tag} */((q, r, o) => standaloneSingle(client => (/** @type {(q: unknown, r: RecordInput, o?: CallOptions) => Promise<import("./index.d.ts").AnyRow>} */(client.tag))(q, r, o)));
/** @type {typeof import("./index.d.ts").tagStream} */
export const tagStream = /** @type {typeof import("./index.d.ts").tagStream} */((q, r, o) => standaloneStream(client => (/** @type {(q: unknown, r: Records, o?: CallOptions) => Stream} */(client.tagStream))(q, r, o)));
/** @type {typeof import("./index.d.ts").score} */
export const score = /** @type {typeof import("./index.d.ts").score} */((q, r, o) => standaloneSingle(client => (/** @type {(q: unknown, r: RecordInput, o?: CallOptions) => Promise<import("./index.d.ts").AnyRow>} */(client.score))(q, r, o)));
/** @type {typeof import("./index.d.ts").scoreStream} */
export const scoreStream = /** @type {typeof import("./index.d.ts").scoreStream} */((q, r, o) => standaloneStream(client => (/** @type {(q: unknown, r: Records, o?: CallOptions) => Stream} */(client.scoreStream))(q, r, o)));
/** @type {typeof import("./index.d.ts").find} */
export const find = /** @type {typeof import("./index.d.ts").find} */((q, r, o) => standaloneSingle(client => (/** @type {(q: unknown, r: RecordInput, o?: CallOptions) => Promise<import("./index.d.ts").AnyRow>} */(client.find))(q, r, o)));
/** @type {typeof import("./index.d.ts").findStream} */
export const findStream = /** @type {typeof import("./index.d.ts").findStream} */((q, r, o) => standaloneStream(client => (/** @type {(q: unknown, r: Records, o?: CallOptions) => Stream} */(client.findStream))(q, r, o)));
/** @type {typeof import("./index.d.ts").recognize} */
export const recognize = /** @type {typeof import("./index.d.ts").recognize} */((r, o) => standaloneSingle(client => (/** @type {(r: RecordInput, o: object) => Promise<import('./index.d.ts').AnyRow>} */(client.recognize))(r, o)));
/** @type {typeof import("./index.d.ts").recognizeStream} */
export const recognizeStream = /** @type {typeof import("./index.d.ts").recognizeStream} */((r, o) => standaloneStream(client => (/** @type {(r: Records, o: object) => Stream} */(client.recognizeStream))(r, o)));
/** @type {typeof import("./index.d.ts").relate} */
export const relate = /** @type {typeof import("./index.d.ts").relate} */((r, o) => standaloneSingle(client => (/** @type {(r: RecordInput, o: object) => Promise<import('./index.d.ts').AnyRow>} */(client.relate))(r, o)));
/** @type {typeof import("./index.d.ts").relateStream} */
export const relateStream = /** @type {typeof import("./index.d.ts").relateStream} */((r, o) => standaloneStream(client => (/** @type {(r: Records, o: object) => Stream} */(client.relateStream))(r, o)));
/** @type {typeof import("./index.d.ts").annotate} */
export const annotate = /** @type {typeof import("./index.d.ts").annotate} */((q, r, o) => standaloneSingle(client => (/** @type {(q: unknown, r: RecordInput, o?: CallOptions) => Promise<import('./index.d.ts').AnyRow>} */(client.annotate))(q, r, o)));
/** @type {typeof import("./index.d.ts").annotateStream} */
export const annotateStream = /** @type {typeof import("./index.d.ts").annotateStream} */((q, r, o) => standaloneStream(client => (/** @type {(q: unknown, r: Records, o?: CallOptions) => Stream} */(client.annotateStream))(q, r, o)));
/** @type {typeof import("./index.d.ts").filter} */
export const filter = /** @type {typeof import("./index.d.ts").filter} */((q, r, o) => standaloneStream(client => (/** @type {(q: unknown, r: Records, o?: CallOptions) => Stream} */(client.filter))(q, r, o)));
/** @type {typeof import("./index.d.ts").rank} */
export const rank = /** @type {typeof import("./index.d.ts").rank} */((q, r, o) => standaloneStream(client => (/** @type {(q: unknown, r: Records, o?: CallOptions) => Stream} */(client.rank))(q, r, o)));
/** @type {typeof import("./index.d.ts").call} */
export const call = (request, records, options) => standaloneStream(client => client.call(request, records, options));
/** Every operation with its request and result schemas, the error codes and the interface version. @returns {unknown} */
export function describe() { return report({operation: "describe"}); }
