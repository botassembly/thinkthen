// @ts-check
import { inspect } from "node:util";
import { FailedError, hostValue, loadNative, nativeError, rawJSON } from "./bridge.js";
export { FailedError } from "./bridge.js";
/** @typedef {import('./index.d.ts').Judgment} Judgment */
/** Either form of missing answer, without treating uncertainty as an error. */
export class NoAnswerError extends Error {
  /** @param {unknown} value */
  static [Symbol.hasInstance](value) {
    return (this === NoAnswerError && value instanceof FailedError)
      || Function.prototype[Symbol.hasInstance].call(this, value);
  }
}
export class UnsureError extends NoAnswerError {
  /** @param {Extract<Judgment, {status:'unsure'}>} row */
  constructor(row) {
    super("The judgment is not sure at the chosen thresholds.");
    this.name = "UnsureError";
    this.row = row;
    this.probability = row.probability;
  }
}
/** @template T @param {Readonly<Record<string, T>>} value @returns {[string, T][]} */
function orderedEntries(value) {
  return Object.entries(value).sort(([left], [right]) => Buffer.compare(Buffer.from(left), Buffer.from(right)));
}
/** @param {Judgment} row @returns {Extract<Judgment, {status:'failed'}> | undefined} */
function firstFailure(row) {
  if (row.status === "failed") return row;
  if (row.function === "annotate" && row.status === "answered" && row.answer && typeof row.answer === "object") {
    for (const [, child] of orderedEntries(/** @type {Record<string, Judgment>} */(row.answer))) {
      if (child.status === "failed") return child;
    }
  }
  return undefined;
}
/** A row's text, printed by the core from the row's JSON as the core wrote it, before any renaming.
 * @param {unknown} wire @returns {string} */
function rowText(wire) {
  try { return loadNative().rowText(JSON.stringify(wire, (_key, /** @type {unknown} */ item) => typeof item === "bigint" ? rawJSON(item.toString()) : item)); }
  catch (error) { throw nativeError(error); }
}
/** What a stream keeps of each record it sent: the caller's own value, and
 * whether its id was a bigint, read once when the record was written. */
/** @typedef {{item: import('./index.d.ts').RecordInput, exactId: boolean}} Original */
/** A row as the core wrote it, as the caller's row type: spans in UTF-16 for
 * reading, and the saved form, with character spans, for toJSON.
 * @param {unknown} raw @param {Original | undefined} original
 * @param {unknown} [parentSource] a form entry shares its form's source object
 * @returns {import('./index.d.ts').AnyRow}
 */
export function result(raw, original, parentSource) {
  const {saved, ...read} = /** @type {Record<string, unknown>} */(raw);
  const wire = /** @type {Record<string, unknown>} */(saved ?? read);
  if (original?.exactId && (typeof read.id === "number" || typeof read.id === "bigint")) read.id = BigInt(read.id);
  const item = original?.item;
  const value = /** @type {import('./index.d.ts').AnyRow} */(hostValue(read));
  /** @type {unknown} */ const answer = value.function === "annotate" && read.answer && typeof read.answer === "object"
    ? Object.freeze(Object.fromEntries(Object.entries(/** @type {Record<string, Record<string, unknown>>} */(read.answer)).map(([name, child]) => {
      const entry = {...child};
      delete entry.saved;
      const entrySaved = {.../** @type {Record<string, Record<string, unknown>>} */(wire.answer)[name] ?? entry};
      delete entrySaved.saved;
      return [name, result({position: read.position, ...(read.id === undefined ? {} : {id: read.id}), ...entry, saved: entrySaved}, original, value.source)];
    }))) : value.answer;
  /** @type {string | undefined} */ let text;
  const printed = () => text ??= rowText(wire);
  const fields = {.../** @type {Record<string, unknown>} */(/** @type {unknown} */(value))};
  delete fields.answer;
  if (parentSource !== undefined) fields.source = parentSource;
  /** @type {Record<string, unknown>} */ const projected = {
    ...fields, item, answered: value.status === "answered", unsure: value.status === "unsure", failed: value.status === "failed",
    probability: "probability" in value ? value.probability : undefined,
    error: "error" in value ? value.error : undefined,
    detail: "detail" in value ? value.detail : undefined,
    get answer() {
      if (value.status === "unsure") throw new UnsureError(/** @type {Extract<Judgment, {status:'unsure'}>} */(/** @type {unknown} */(projected)));
      if (value.status === "failed") throw new FailedError([/** @type {Extract<Judgment, {status:'failed'}>} */(/** @type {unknown} */(projected))]);
      return answer;
    },
    throwIfFailed() {
      const row = /** @type {Judgment} */(/** @type {unknown} */(projected));
      const failure = firstFailure(row);
      if (failure) throw new FailedError([failure]);
      return projected;
    },
    toString() { return printed(); },
    [inspect.custom]() { return printed(); },
    /** @param {string} hint */
    [Symbol.toPrimitive](hint) {
      if (hint === "string") return printed();
      throw new TypeError("read result.answer before comparing or converting a result");
    },
    toJSON() {
      const copy = structuredClone(wire);
      if (typeof copy.id === "bigint") copy.id = rawJSON(copy.id.toString());
      return copy;
    },
  };
  Object.defineProperty(projected, "answer", {enumerable: false});
  for (const name of ["throwIfFailed", "toString", "toJSON", inspect.custom, Symbol.toPrimitive]) {
    Object.defineProperty(projected, name, {enumerable: false});
  }
  return /** @type {import('./index.d.ts').AnyRow} */(Object.freeze(/** @type {unknown} */(projected)));
}
/** Promise of the one result; forgotten await cannot silently read no answer.
 * @template R @param {Promise<R>} pending @returns {Promise<R>}
 */
export function resultPromise(pending) {
  void pending.catch(() => {});
  for (const name of ["answer", "answered", "unsure", "failed", "probability", "error", "status", "detail", "item", "throwIfFailed"]) {
    void Object.defineProperty(pending, name, {get() { throw new TypeError("await the call before reading its result"); }});
  }
  return pending;
}
/** The record of each row a kept-only filter gives, in input order.
 * @template T @param {import('./index.d.ts').RowStream<import('./index.d.ts').AnyRow & {readonly item: T}>} source @returns {import('./index.d.ts').RowStream<T>}
 */
export function keptRecords(source) {
  const items = {
    [Symbol.asyncIterator]() { return items; },
    async next() {
      const step = await source.next();
      return step.done ? step : {done: false, value: step.value.item};
    },
    return: async () => { await source.return(); return /** @type {IteratorReturnResult<undefined>} */({done: true, value: undefined}); },
    async [Symbol.asyncDispose]() { await source.return(); },
    async toArray() { return (await source.toArray()).map(row => row.item); },
  };
  return /** @type {import('./index.d.ts').RowStream<T>} */(/** @type {unknown} */(items));
}
