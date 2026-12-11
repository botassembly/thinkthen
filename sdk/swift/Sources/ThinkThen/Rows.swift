import Foundation
import Synchronization

/// Drives one call for one stream: opens it at the first read, sends the caller's records
/// when the core asks for one, and turns each result into the stream's element.
final class Driver<A: Sendable>: Sendable {
  private struct State: Sendable {
    var busy = false, cancelled = false, finished = false
    var call: NativeCall?
    /// The caller's records by position, until the call settles them.
    var items: [Int: any Sendable] = [:]
    /// A filter's failed records by position, for its one error.
    var failed: [Int: any Sendable] = [:]
    var sent = 0
    /// The records up to this position are dropped from items.
    var dropped = 0
    var held = false
    mutating func drop(through settled: Int) {
      while dropped < settled {
        dropped += 1
        items.removeValue(forKey: dropped)
      }
    }
  }
  private let state = Mutex(State())
  private let client: Client
  private let request: Result<Data, any Error>
  private let input: (any RecordSource)?
  private let filter: Bool
  private let decode: @Sendable (JSONValue, (any Sendable)?) throws -> A
  /// input is nil when the request holds its records; the caller's records are kept by position
  /// and handed back with each row. A filter shows only its kept rows.
  init(
    client: Client, request: Result<Data, any Error>, input: (any RecordSource)?,
    filter: Bool = false, decode: @escaping @Sendable (JSONValue, (any Sendable)?) throws -> A
  ) {
    self.client = client
    self.request = request
    self.input = input
    self.filter = filter
    self.decode = decode
  }
  /// Any thread, at any time: the waiting read or record ends at once.
  func cancel() {
    let call = state.withLock { state in
      state.cancelled = true
      return state.call
    }
    call?.cancel()
    input?.cancel()
  }
  func next() async throws -> A? {
    let proceed = try state.withLock { state -> Bool in
      guard !state.busy else { throw layerError("usage.argument") }
      if state.finished { return false }
      state.busy = true
      return true
    }
    guard proceed else { return nil }
    defer { state.withLock { $0.busy = false } }
    do {
      return try await withTaskCancellationHandler {
        try await advance()
      } onCancel: {
        cancel()
      }
    } catch {
      let (call, failed) = state.withLock { state in
        state.finished = true
        defer {
          state.items.removeAll()
          state.failed.removeAll()
        }
        return (state.call, state.failed)
      }
      input?.cancel()
      await call?.close()
      if Task.isCancelled || state.withLock({ $0.cancelled }) { throw CancellationError() }
      if let failure = error as? RecordFailure {
        throw Failed(
          failure.failure,
          rows: try failure.rows.map { row in
            try AnyRow(saved: row, item: row.object["position"]?.int.flatMap { failed[$0] })
          })
      }
      throw error
    }
  }
  private func advance() async throws -> A? {
    if state.withLock({ $0.cancelled }) || Task.isCancelled { throw CancellationError() }
    let call = try await opened()
    while true {
      let step = await call.next()
      // Each read settles the records the call no longer needs; a row takes its own first.
      let settled = Int(call.settled())
      switch step {
      case .result(let data):
        let row = try JSONDecoder().decode(JSONValue.self, from: data)
        let position = row.object["position"]?.int
        let (item, shown) = state.withLock { state in
          let item = position.flatMap { state.items.removeValue(forKey: $0) }
          state.drop(through: settled)
          guard filter, row.object["status"]?.string == "failed", let position else {
            return (item, true)
          }
          state.failed[position] = item
          return (nil, false)
        }
        if shown { return try decode(row, item) }
      case .end:
        state.withLock { state in
          state.finished = true
          state.items.removeAll()
        }
        await call.close()
        return nil
      case .failed(let error): throw error
      case .needsInput:
        state.withLock { $0.drop(through: settled) }
        guard let input, !state.withLock({ $0.held }), let record = try await input.next() else {
          call.endInput()
          continue
        }
        if state.withLock({ $0.cancelled }) { throw CancellationError() }
        state.withLock { state in
          state.sent += 1
          state.items[state.sent] = record.item
        }
        try call.send(record.json)
      }
    }
  }
  private func opened() async throws -> NativeCall {
    if let call = state.withLock({ $0.call }) { return call }
    var body = try request.get()
    if let records = input?.held() {
      // The request is one JSON object: end it with the records instead of its closing brace.
      body.removeLast()
      body.append(contentsOf: Data(#","records":["#.utf8))
      for (index, record) in records.enumerated() {
        if index > 0 { body.append(UInt8(ascii: ",")) }
        body.append(record.json)
      }
      body.append(contentsOf: Data("]}".utf8))
      state.withLock { state in
        state.held = true
        for (index, record) in records.enumerated() { state.items[index + 1] = record.item }
      }
    }
    let call = try await NativeCall.open(Native.loaded.get(), client: client, request: body)
    let cancelled = state.withLock { state in
      state.call = call
      return state.cancelled
    }
    if cancelled { call.cancel() }
    return call
  }
  // A stream dropped unfinished: stop the call and the caller's source. The call frees itself.
  deinit {
    state.withLock { $0.call }?.cancel()
    input?.cancel()
  }
}

// The stream holds the active driver weakly, so dropping the iterator releases it.
private final class Traversal<A: Sendable>: Sendable {
  private struct State: Sendable {
    var claimed = false, cancelled = false
    weak var driver: Driver<A>?
  }
  private let state = Mutex(State())
  let make: @Sendable () -> Driver<A>
  init(_ make: @escaping @Sendable () -> Driver<A>) { self.make = make }
  func claim() -> Driver<A>? {
    let (driver, cancelled) = state.withLock { state -> (Driver<A>?, Bool) in
      guard !state.claimed else { return (nil, false) }
      state.claimed = true
      let driver = make()
      state.driver = driver
      return (driver, state.cancelled)
    }
    if cancelled { driver?.cancel() }
    return driver
  }
  func cancel() {
    let driver = state.withLock {
      $0.cancelled = true
      return $0.driver
    }
    driver?.cancel()
  }
}
/// A lazy, single-pass stream. Dropping its iterator stops the call.
public final class Rows<Element: Sendable>: AsyncSequence, Sendable {
  /// The stream may throw a ThinkThen error or CancellationError.
  public typealias Failure = any Error
  private let iterator: @Sendable () -> AsyncIterator
  private let cancellation: @Sendable () -> Void
  init(make: @escaping @Sendable () -> Driver<Element>) {
    let traversal = Traversal(make)
    iterator = { AsyncIterator(traversal.claim()) }
    cancellation = { traversal.cancel() }
  }
  init(iterator: @escaping @Sendable () -> AsyncIterator, cancel: @escaping @Sendable () -> Void) {
    self.iterator = iterator
    cancellation = cancel
  }
  /// Reads the stream. Each read waits without holding a thread of Swift's cooperative pool.
  public final class AsyncIterator: AsyncIteratorProtocol, Sendable {
    /// The stream may throw a ThinkThen error or CancellationError.
    public typealias Failure = any Error
    private let advance: @Sendable () async throws -> Element?
    private let cancellation: @Sendable () -> Void
    fileprivate init(_ driver: Driver<Element>?) {
      advance = {
        guard let driver else { throw layerError("usage.argument") }
        return try await driver.next()
      }
      cancellation = { driver?.cancel() }
    }
    init(
      next: @escaping @Sendable () async throws -> Element?, cancel: @escaping @Sendable () -> Void
    ) {
      advance = next
      cancellation = cancel
    }
    /// Read the next element, return nil at the end, or throw the stream error.
    public func next() async throws -> Element? { try await advance() }
    /// Read the next element, return nil at the end, or throw the stream error.
    public func next(isolation actor: isolated (any Actor)?) async throws -> Element? {
      try await next()
    }
    deinit { cancellation() }
  }
  /// Claim the single traversal; a second traversal throws UsageError.
  public func makeAsyncIterator() -> AsyncIterator { iterator() }
  /// Stop pending input and the call; the next read throws CancellationError.
  public func cancel() { cancellation() }
  /// Read the remaining stream into an array, preserving any iteration error.
  public func collect() async throws -> [Element] {
    let iterator = makeAsyncIterator()
    var output: [Element] = []
    while let element = try await iterator.next() { output.append(element) }
    return output
  }
}
