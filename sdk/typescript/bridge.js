// @ts-check
import { createRequire } from "node:module";
import { fileURLToPath } from "node:url";
import { libcRefusal } from "./libc.js";
/** @typedef {{receiveNow(): string | null, settled(): number, send(text: string | undefined, isText: boolean): void, endInput(): void, cancel(): void, close(): void}} NativeCall */
/** @typedef {{call(request: string): NativeCall}} NativeClient */
/** @typedef {{NativeClient: new (settings: string) => NativeClient, call(request: string): NativeCall, layerError(code: string, function_?: string): never, rowText(row: string): string}} Native */
/** @typedef {{code: string, family: string, class: string, message: string, http_status?: number, failed?: unknown[]}} Report */

// The interface major version this layer was built for.
const INTERFACE_MAJOR = 6;

export class ThinkThenError extends Error {
  /** @param {{code: string, message: string, httpStatus?: number}} error @param {ErrorOptions} [options] */
  constructor(error, options) {
    super(error.message, options);
    this.name = new.target.name;
    this.code = error.code;
    if (error.httpStatus !== undefined) this.httpStatus = error.httpStatus;
  }
}
export class UsageError extends ThinkThenError {}
export class SetupError extends ThinkThenError {}
export class BackendError extends ThinkThenError {}
export class InternalError extends ThinkThenError {}
export class CancelledError extends ThinkThenError {
  /** @param {ConstructorParameters<typeof ThinkThenError>[0]} error @param {ErrorOptions} [options] */
  constructor(error, options) { super(error, options); this.name = "AbortError"; }
}
/** @typedef {import('./index.d.ts').Judgment} Judgment */
export class FailedError extends ThinkThenError {
  /**
   * @param {readonly Extract<Judgment, {status:'failed'}>[]} rows
   * @param {{code: string, message: string, httpStatus?: number}} [error]
   */
  constructor(rows, error) {
    const row = rows[0];
    if (!row && !error) throw new TypeError("FailedError requires at least one failed row or form entry.");
    super(error ?? /** @type {Extract<Judgment, {status:'failed'}>} */(row).error);
    this.row = row;
    this.rows = Object.freeze([...rows]);
  }
}
/** The error type for each class the core names. */
const CLASSES = /** @type {Readonly<Record<string, typeof ThinkThenError>>} */({
  usage: UsageError, setup: SetupError, backend: BackendError, cancelled: CancelledError, internal: InternalError,
});

/** @param {Report} report @param {(rows: unknown[]) => readonly Extract<Judgment, {status:'failed'}>[]} [failed] @returns {ThinkThenError} */
function reported(report, failed) {
  const error = {code: report.code, message: report.message, ...(report.http_status === undefined ? {} : {httpStatus: report.http_status})};
  // A kept-only filter's error carries its failed rows; a record's class is a failure too.
  if (report.failed?.length || report.class === "record") return new FailedError(failed?.(report.failed ?? []) ?? [], error);
  return new (CLASSES[report.class] ?? ThinkThenError)(error);
}
/**
 * The core's error, from the JSON a native call threw, as the type its class names.
 * Any other error passes through unchanged.
 * @param {unknown} error @param {(rows: unknown[]) => readonly Extract<Judgment, {status:'failed'}>[]} [failed]
 * @returns {unknown}
 */
export function nativeError(error, failed) {
  if (error instanceof ThinkThenError || !(error instanceof Error)) return error;
  /** @type {unknown} */ let report;
  try { report = parse(error.message); } catch { return error; }
  if (report === null || typeof report !== "object" || !("code" in report) || !("class" in report)) return error;
  return reported(/** @type {Report} */(report), failed);
}

/** Raise the error the layer raises itself, worded by the core. @param {string} code @param {string} [function_] @returns {never} */
export function layerError(code, function_) {
  try { loadNative().layerError(code, function_); }
  catch (error) { throw nativeError(error); }
  throw new TypeError(code);
}

/** JSON text as plain values, with each whole number past the safe range as an exact bigint. @param {string} text @returns {unknown} */
export function parse(text) {
  /** @type {(key: string, value: unknown, context?: {source?: string}) => unknown} */
  const exact = (_key, value, context) => typeof value === "number" && !Number.isSafeInteger(value)
    && context?.source !== undefined && /^-?\d+$/.test(context.source) ? BigInt(context.source) : value;
  return JSON.parse(text, /** @type {(key: string, value: unknown) => unknown} */(/** @type {unknown} */(exact)));
}

const require = createRequire(import.meta.url);
const enginePath = fileURLToPath(new URL("./thinkthen.node", import.meta.url));
/** @param {unknown} error @returns {SetupError} */
function loadFailure(error) {
  return new SetupError({ code: "local.io", message: `cannot load native engine ${enginePath}: ${error instanceof Error ? error.message : String(error)}` });
}
/** @type {Native | undefined} */
let cached;
/** @returns {Native} */
export function loadNative() {
  if (cached) return cached;
  if (process.platform === "linux") {
    const refusal = libcRefusal(process.report.getReport());
    if (refusal) throw new SetupError({code: "local.io", message: refusal});
  }
  /** @type {Native} */ let loaded;
  /** @type {unknown} */ let description;
  try {
    const module = /** @type {unknown} */(require("./thinkthen.node"));
    loaded = /** @type {Native} */(module);
    description = parse(/** @type {string} */(loaded.call(JSON.stringify({operation: "describe"})).receiveNow()));
  } catch (error) { throw loadFailure(error); }
  const major = /** @type {{interface?: {major?: unknown}}} */(description).interface?.major;
  if (major !== INTERFACE_MAJOR) { try { loaded.layerError("usage.abi"); } catch (error) { throw nativeError(error); } }
  cached = loaded;
  return loaded;
}

/**
 * The one result of an operation that answers when it opens, such as toolbox or usage.
 * @param {object} request @param {NativeClient} [client] @returns {unknown}
 */
export function report(request, client) {
  const text = encode(request, "usage.argument");
  try { return parse(/** @type {string} */((client ?? loadNative()).call(text).receiveNow())); }
  catch (error) { throw nativeError(error); }
}

/** JSON text JSON.stringify writes as it is. @param {string} text @returns {object} */
export function rawJSON(text) { return /** @type {typeof JSON & {rawJSON(text: string): object}} */(JSON).rawJSON(text); }
/** @param {unknown} value @param {{exactId: boolean}} [record] set when the value is a record, and told whether its id is a bigint @returns {unknown} */
function jsonValue(value, record) {
  /** @type {Set<object>} */ const ancestors = new Set();
  /** @param {unknown} item @param {boolean} [root] @returns {unknown} */
  const visit = (item, root = false) => {
    if (item === null || typeof item === "string" || typeof item === "boolean") return item;
    if (typeof item === "number" && Number.isFinite(item)) return item;
    if (typeof item !== "object" || ancestors.has(item)) throw new TypeError();
    if (!Array.isArray(item) && Object.getPrototypeOf(item) !== Object.prototype && Object.getPrototypeOf(item) !== null) throw new TypeError();
    if (Object.getOwnPropertySymbols(item).some(key => Object.prototype.propertyIsEnumerable.call(item, key))) throw new TypeError();
    ancestors.add(item);
    /** @type {unknown} */ let result;
    if (Array.isArray(item)) {
      const children = [];
      const length = item.length;
      for (let index = 0; index < length; index++) children.push(visit(/** @type {unknown} */(item[index])));
      result = children;
    } else {
      /** @type {[string, unknown][]} */ const entries = [];
      for (const [key, child] of Object.entries(item)) {
        if (record && root && key === "id") {
          // An id is written exactly: a bigint as its digits, and no number JavaScript has already rounded.
          if (typeof child === "bigint") { record.exactId = true; entries.push([key, rawJSON(child.toString())]); continue; }
          if (typeof child === "number" && !Number.isSafeInteger(child)) throw new TypeError();
        }
        entries.push([key, visit(child)]);
      }
      result = Object.fromEntries(entries);
    }
    ancestors.delete(item);
    return result;
  };
  return visit(value, true);
}
/** JSON text for a value, or the core's error for `code` when JavaScript cannot write it. @param {unknown} value @param {string} code @returns {string} */
export function encode(value, code) {
  /** @type {string | undefined} */ let text;
  try { text = JSON.stringify(jsonValue(value)); } catch { /* refused below */ }
  return text ?? layerError(code);
}
/** @param {unknown} value @returns {unknown} */
export function hostValue(value) {
  if (Array.isArray(value)) return Object.freeze(value.map(hostValue));
  if (value === null || typeof value !== "object") return value;
  /** @type {Record<string, unknown>} */
  const fields = Object.fromEntries(Object.entries(value).map(([key, item]) => [key, hostValue(item)]));
  if (typeof fields.function === "string") {
    if (fields.source && typeof fields.source === "object" && "question_identity" in fields.source) {
      const {question_identity, ...source} = fields.source;
      fields.source = Object.freeze({...source, questionIdentity: question_identity});
    }
    if (fields.error && typeof fields.error === "object" && "http_status" in fields.error) {
      const {http_status, ...error} = fields.error;
      fields.error = Object.freeze({...error, httpStatus: http_status});
    }
  }
  return Object.freeze(fields);
}
/** A deep frozen copy, or the core's error for `code`. @param {unknown} value @param {string} code @returns {unknown} */
export function snapshot(value, code) { return hostSnapshot(JSON.parse(encode(value, code))); }
/** @param {unknown} value @returns {unknown} */
export function hostSnapshot(value) {
  if (value !== null && typeof value === "object") {
    for (const item of Object.values(value)) hostSnapshot(item);
    Object.freeze(value);
  }
  return value;
}

/**
 * A record as the call takes it: text, JSON text, or no text for a value that
 * cannot be a record; and whether its id is a bigint, so its row's id is one too.
 * @param {unknown} record @returns {{text: string | undefined, isText: boolean, exactId: boolean}}
 */
export function encodeRecord(record) {
  if (typeof record === "string") return {text: record, isText: true, exactId: false};
  // undefined is a missing record, as null is.
  if (record === undefined) return {text: "null", isText: false, exactId: false};
  const found = {exactId: false};
  try { return {text: JSON.stringify(jsonValue(record, found)), isText: false, exactId: found.exactId}; }
  catch { return {text: undefined, isText: false, exactId: false}; }
}
