import Dispatch
import Foundation
import Synchronization

/// A native pointer handed between threads; its owner says who may use it when.
struct Pointer: @unchecked Sendable { let value: OpaquePointer }

/// One open general call, with no thread of its own. Reads, sends and the end of input come from
/// one task at a time; any thread may cancel. A read that waits does so on a thread GCD lends this
/// call's queue for as long as that read waits, never on a thread of Swift's cooperative pool.
/// Closing cancels, waits for a waiting read to leave, then frees.
final class NativeCall: Sendable {
  private struct State {
    var reading = false
    var freed = false
    var leaving: [CheckedContinuation<Void, Never>] = []
  }
  private let native: Native
  private let pointer: Pointer
  private let state = Mutex(State())
  // A serial queue targets GCD's shared pool, which lends it a thread while it has work.
  private let queue: DispatchQueue

  private init(native: Native, pointer: OpaquePointer, queue: DispatchQueue) {
    self.native = native
    self.pointer = Pointer(value: pointer)
    self.queue = queue
  }

  /// Open a call on a lent thread: opening may read files before it returns.
  static func open(_ native: Native, client: Client?, request: Data) async throws -> NativeCall {
    let queue = DispatchQueue(label: "ThinkThen.call")
    return try await withCheckedThrowingContinuation { continuation in
      queue.async {
        continuation.resume(
          with: Result {
            let pointer = try native.openCall(client?.pointer.value, request)
            return NativeCall(native: native, pointer: pointer, queue: queue)
          })
      }
    }
  }

  /// Read the next step, waiting on a lent thread until the core has one.
  func next() async -> Native.Step {
    await withCheckedContinuation { continuation in
      queue.async { continuation.resume(returning: self.nextHere()) }
    }
  }
  private func nextHere() -> Native.Step {
    let open = state.withLock { state in
      if state.freed { return false }
      state.reading = true
      return true
    }
    guard open else { return .failed(CancellationError()) }
    let step = native.next(pointer.value)
    let leaving = state.withLock { state in
      state.reading = false
      defer { state.leaving.removeAll() }
      return state.leaving
    }
    for waiter in leaving { waiter.resume() }
    return step
  }
  func send(_ record: Data) throws { try native.send(pointer.value, record) }
  /// The records, from the first, the call no longer needs; read by the task that reads.
  func settled() -> UInt64 { state.withLock { $0.freed ? 0 : native.settled(pointer.value) } }
  func endInput() { native.endInput(pointer.value) }
  /// Ask the call to stop. It returns at once, and a waiting read returns cancelled.
  func cancel() {
    state.withLock { state in
      if !state.freed { native.cancel(pointer.value) }
    }
  }
  /// Cancel, wait for a waiting read to leave, then free. Freeing returns at once.
  func close() async {
    cancel()
    await withCheckedContinuation { continuation in
      let idle = state.withLock { state in
        if state.reading { state.leaving.append(continuation) }
        return !state.reading
      }
      if idle { continuation.resume() }
    }
    let owner = state.withLock { state in
      defer { state.freed = true }
      return !state.freed
    }
    if owner { native.free(pointer.value) }
  }
  // A waiting read holds this call, so none is waiting here. A stream dropped unfinished
  // lands here: freeing stops it and returns at once.
  deinit {
    let freed = state.withLock { $0.freed }
    if !freed { native.free(pointer.value) }
  }
}

/// One record as the library reads it, with the caller's value it came from.
struct InputRecord: Sendable {
  let json: Data
  let item: any Sendable
  /// False when the record would not encode, and its bytes are there for the library to fail.
  let encoded: Bool
  init<T: Encodable & Sendable>(_ item: T) {
    self.item = item
    let value: any Encodable =
      switch item as? Record {
      case .text(let text): text
      case .json(let json): json
      case .missing: JSONValue.null
      case nil: item
      }
    do {
      json = try JSONEncoder().encode(value)
      encoded = true
    } catch {
      // Bytes that are not UTF-8: the library fails this record in its own row.
      json = Data([0xFF])
      encoded = false
    }
  }
}

/// The caller's records, read one at a time when the core asks for one.
protocol RecordSource: Sendable {
  /// Every record at once, when the caller already holds them all and each encodes; they go in
  /// the request. Records sent one at a time read as a stream, whose idle gaps while the caller
  /// handles a row make the library send part-filled batches.
  func held() -> [InputRecord]?
  func next() async throws -> InputRecord?
  func cancel()
}
extension RecordSource {
  func held() -> [InputRecord]? { nil }
}

/// A plain sequence, read on the reading task, or held whole when it is a collection.
private final class SequenceSource<S: Sequence & Sendable>: RecordSource
where S.Element: Encodable & Sendable {
  private let source: S
  private let iterator: Mutex<S.Iterator>
  init(_ source: S) {
    self.source = source
    iterator = Mutex(source.makeIterator())
  }
  func held() -> [InputRecord]? {
    // Only a collection can be read twice; a record that will not encode is sent instead.
    guard source is any Collection else { return nil }
    let records = source.map(InputRecord.init)
    return records.allSatisfy(\.encoded) ? records : nil
  }
  func next() -> InputRecord? { iterator.withLock { $0.next().map(InputRecord.init) } }
  func cancel() {}
}

/// An async sequence, read in one task of its own so that a cancelled stream never waits for a
/// source that ignores cancellation. The task starts at the first read, so a stream never read
/// holds no task, and asks the source for a record only when the core asks for one; a record
/// that arrives after the stream is cancelled is dropped.
private final class AsyncSource: RecordSource {
  private struct State {
    var asked: CheckedContinuation<Bool, Never>?
    var requested = false, stopped = false
    var waiting: CheckedContinuation<Result<InputRecord?, any Error>, Never>?
  }
  private enum Ask {
    case stopped, waiting
    case wake(CheckedContinuation<Bool, Never>)
  }
  private let state = Mutex(State())
  private let task = Mutex<Task<Void, Never>?>(nil)
  /// The reading task's work, given the source it serves.
  private let read: @Sendable (AsyncSource) async -> Void

  init<S: AsyncSequence & Sendable>(_ source: S) where S.Element: Encodable & Sendable {
    read = { owner in
      var iterator = source.makeAsyncIterator()
      while await owner.asked() {
        let result: Result<InputRecord?, any Error>
        do { result = .success(try await iterator.next().map(InputRecord.init)) } catch {
          result = .failure(error)
        }
        let waiting = owner.state.withLock { state in
          defer { state.waiting = nil }
          return state.waiting
        }
        waiting?.resume(returning: result)
      }
    }
  }
  private func startReading() {
    task.withLock { task in
      guard task == nil, !state.withLock({ $0.stopped }) else { return }
      task = Task { [self] in await read(self) }
    }
  }
  /// Wait until the reading task asks for a record; false once the stream stops.
  private func asked() async -> Bool {
    await withCheckedContinuation { continuation in
      let ready: Bool? = state.withLock { state in
        if state.stopped { return false }
        if state.requested {
          state.requested = false
          return true
        }
        state.asked = continuation
        return nil
      }
      if let ready { continuation.resume(returning: ready) }
    }
  }
  func next() async throws -> InputRecord? {
    startReading()
    let result = await withCheckedContinuation { continuation in
      let ask: Ask = state.withLock { state in
        if state.stopped { return .stopped }
        state.waiting = continuation
        guard let asked = state.asked else {
          state.requested = true
          return .waiting
        }
        state.asked = nil
        return .wake(asked)
      }
      switch ask {
      case .stopped: continuation.resume(returning: .failure(CancellationError()))
      case .waiting: break
      case .wake(let asked): asked.resume(returning: true)
      }
    }
    return try result.get()
  }
  func cancel() {
    let (asked, waiting) = state.withLock { state in
      state.stopped = true
      defer {
        state.asked = nil
        state.waiting = nil
      }
      return (state.asked, state.waiting)
    }
    asked?.resume(returning: false)
    waiting?.resume(returning: .failure(CancellationError()))
    task.withLock { $0 }?.cancel()
  }
}

func source<S: Sequence & Sendable>(_ input: S) -> any RecordSource
where S.Element: Encodable & Sendable { SequenceSource(input) }
func source<S: AsyncSequence & Sendable>(_ input: S) -> any RecordSource
where S.Element: Encodable & Sendable { AsyncSource(input) }
