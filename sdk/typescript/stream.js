// @ts-check
import { CancelledError, encodeRecord, layerError, nativeError, parse } from "./bridge.js";
/** @typedef {import('./bridge.js').NativeCall} NativeCall */
/** @typedef {import('./index.d.ts').RecordInput} RecordInput */
/** @typedef {Iterable<unknown> | AsyncIterable<unknown>} Source */
/** @typedef {Extract<import('./index.d.ts').Judgment, {status:'failed'}>} FailedRow */
/** @typedef {import('./answers.js').Original} Original */
/** @typedef {{rejected: boolean, value?: IteratorResult<unknown>, error?: unknown, promise: Promise<void>}} Pull one record being fetched */

/**
 * @typedef {object} Options
 * @property {AbortSignal} [signal] cancels the call
 * @property {() => Promise<void>} release runs once when the stream has closed
 * @property {(value: unknown, original: Original | undefined) => unknown} [result] each result as the caller sees it, given the record at its position
 * @property {boolean} [kept] a filter's: show no failed row, but keep its record for the error that names it
 */

const DONE = Object.freeze({done: /** @type {const} */(true), value: undefined});

/**
 * Wait before asking a call again: the next turns of Node's loop first, since
 * a record just sent is usually answered within microseconds, then 1, 2, 4, 8
 * and 16 ms, then 20 ms each time. Nothing waits on a thread, so Node's file
 * and DNS work keep libuv's pool.
 * @param {number} tries how many reads in a row found nothing
 * @returns {Promise<void>}
 */
function pause(tries) {
  return new Promise(resolve => {
    if (tries < TURNS) setImmediate(resolve);
    else setTimeout(resolve, Math.min(2 ** (tries - TURNS), 20));
  });
}
/** Loop turns a read waits before it waits on a timer. */
const TURNS = 64;

/**
 * One general call as an async iterator. Each read asks the call for its next
 * result; when the call has room for a record, the next record comes from
 * `records`. While that record is fetched the read waits for it, so a row that
 * finishes meanwhile comes when the record arrives or the input ends.
 * The call opens on the first read, so a stream that is never read costs nothing.
 * @param {(hold: (held: Original[]) => void) => NativeCall | undefined} open opens the call; it may hand over the records the request carries, or open nothing when the signal aborted @param {Source | undefined} records @param {Options} options
 * @returns {import('./index.d.ts').RowStream<unknown>}
 */
export function stream(open, records, {signal, release, result = value => value, kept = false}) {
  /** @type {NativeCall | undefined} */ let call;
  /** @type {Iterator<unknown> | AsyncIterator<unknown> | undefined} */ let iterator;
  /** @type {Pull | undefined} */ let pull;
  /** @type {Map<number, Original>} */ const originals = new Map();
  /** @type {Map<number, Original>} */ const failed = new Map();
  let position = 0, freed = 0, idle = 0, stopped = false, aborted = false, inputEnded = false;
  /** @type {{error: unknown} | undefined} */ let failure;
  /** @type {Promise<void> | undefined} */ let cleaning;
  /** @type {() => void} */ let interrupt = () => {};
  const interrupted = new Promise(resolve => { interrupt = () => { resolve(undefined); }; });
  // Another read, a return or an abort may stop the stream while this one waits.
  const isStopped = () => stopped;

  /** @param {unknown} value @returns {number | undefined} */
  const at = value => value !== null && typeof value === "object" && "position" in value && typeof value.position === "number" ? value.position : undefined;
  /**
   * The row with the record at its position, which it takes; undefined for a filter's failed row,
   * whose record waits for the error.
   * @param {unknown} value @returns {{value: unknown} | undefined}
   */
  const take = value => {
    const where = at(value);
    const original = where === undefined ? undefined : originals.get(where);
    if (where !== undefined) originals.delete(where);
    if (kept && where !== undefined && /** @type {{status?: unknown}} */(value).status === "failed") {
      if (original) failed.set(where, original);
      return undefined;
    }
    return {value: result(value, original)};
  };
  /** @param {unknown[]} rows */
  const failedRows = rows => /** @type {FailedRow[]} */(rows.map(row => {
    const where = at(row);
    return result(row, where === undefined ? undefined : failed.get(where) ?? originals.get(where));
  }));

  function cancelled() {
    try { return layerError("local.cancelled"); }
    catch (error) {
      const core = /** @type {import('./bridge.js').ThinkThenError} */(error);
      return new CancelledError({code: core.code, message: core.message}, {cause: signal?.reason});
    }
  }
  function onAbort() {
    if (stopped) return;
    aborted = true;
    failure = {error: cancelled()};
    void stop();
  }
  /** Stop the call, free it, and return the source once. */
  function stop() {
    if (cleaning) return cleaning;
    stopped = true;
    interrupt();
    signal?.removeEventListener("abort", onAbort);
    call?.cancel();
    // A generator answers return only after its pending next; abort does not wait for it.
    const returned = Promise.resolve().then(async () => { if (!inputEnded && iterator?.return) await iterator.return(); });
    returned.catch(() => {});
    cleaning = (async () => {
      try { call?.close(); await (aborted ? undefined : returned); }
      catch (error) { failure ??= {error}; }
      finally { iterator = undefined; pull = undefined; originals.clear(); failed.clear(); await release(); }
    })();
    return cleaning;
  }
  function startPull() {
    /** @type {Pull} */
    const fetching = {rejected: false, promise: Promise.resolve()};
    fetching.promise = (async () => {
      try {
        const source = /** @type {Source} */(records);
        iterator ??= Symbol.asyncIterator in source ? source[Symbol.asyncIterator]() : source[Symbol.iterator]();
        fetching.value = await iterator.next();
      } catch (error) { fetching.rejected = true; fetching.error = error; }
    })();
    return fetching;
  }
  /** Take the records the request carries, at positions 1, 2, ..., in place of the source. @param {Original[]} held */
  function hold(held) {
    for (const original of held) originals.set(++position, original);
    records = undefined;
  }
  /** Send the fetched record, or end input. @param {NativeCall} open @param {Pull} fetched */
  function feed(open, fetched) {
    pull = undefined;
    if (fetched.rejected) throw fetched.error;
    if (fetched.value?.done) { inputEnded = true; open.endInput(); return; }
    const item = /** @type {RecordInput} */(fetched.value?.value);
    const {text, isText, exactId} = encodeRecord(item);
    originals.set(++position, {item, exactId});
    try { open.send(text, isText); } catch (error) { throw nativeError(error); }
  }
  /** @returns {Promise<{value: unknown} | undefined>} */
  async function advance() {
    if (!call) {
      if (signal?.aborted) { onAbort(); return undefined; }
      try { call = open(hold); } catch (error) { throw nativeError(error); }
      // No call opened: the signal aborted while the records were read.
      if (!call) { onAbort(); return undefined; }
      signal?.addEventListener("abort", onAbort, {once: true});
    }
    for (;;) {
      if (isStopped()) return undefined;
      if (pull) {
        // Nothing waits on Node's pool meanwhile, so a source that never answers lets Node exit.
        const fetching = pull;
        await Promise.race([fetching.promise, interrupted]);
        if (!isStopped()) feed(call, fetching);
        continue;
      }
      /** @type {string | null} */ let step;
      try { step = call.receiveNow(); }
      catch (error) { throw nativeError(error, failedRows); }
      // A row takes its own record first, since the count of settled records includes it.
      const row = step === null || step === "end" || step === "input" ? undefined : take(parse(step));
      for (const settled = call.settled(); freed < settled; freed++) originals.delete(freed + 1);
      if (step === null) { await Promise.race([pause(idle++), interrupted]); continue; }
      idle = 0;
      if (isStopped()) continue;
      if (step === "end") return undefined;
      if (step === "input") {
        if (records === undefined) { inputEnded = true; call.endInput(); }
        else pull = startPull();
        continue;
      }
      if (row) return row;
    }
  }
  async function next() {
    if (!stopped) {
      try {
        const read = await advance();
        if (read) return {done: false, value: read.value};
      } catch (error) {
        if (!isStopped()) failure = {error};
      }
    }
    await stop();
    const thrown = failure;
    failure = undefined;
    if (thrown) throw thrown.error;
    return DONE;
  }
  // Reads run one at a time, in the order they were asked for.
  /** @type {Promise<unknown>} */ let queue = Promise.resolve();
  const iterable = {
    [Symbol.asyncIterator]() { return iterable; },
    next() {
      const pending = queue.then(next);
      queue = pending.catch(() => {});
      return pending;
    },
    async return() { await stop(); return DONE; },
    async [Symbol.asyncDispose]() { await iterable.return(); },
    async toArray() { const rows = []; for await (const row of iterable) rows.push(row); return rows; },
  };
  return /** @type {import('./index.d.ts').RowStream<unknown>} */(/** @type {unknown} */(iterable));
}
