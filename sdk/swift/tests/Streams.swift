import Foundation
import ThinkThen

/// The client's totals once every call it opened has finished, read through the general call.
func settledUsage(_ client: Client) async throws -> [String: JSONValue] {
  let results = try await client.call(["operation": "usage", "settled": true] as JSONValue)
    .collect()
  guard results.count == 1, case .object(let usage) = results[0] else {
    preconditionFailure("usage gave \(results.count) results")
  }
  return usage
}

// Feature: the general call runs an operation the layer has no typed function for.
func generalCall(_ client: Client) async throws {
  let described = try await client.call(["operation": "describe"] as JSONValue).collect()
  guard described.count == 1, case .object(let description) = described[0],
    case .array(let operations) = description["operations"]
  else { preconditionFailure("describe gave no operations") }
  precondition(
    operations.contains { $0.objectValue["name"] == "describe" }, "describe does not list itself")
  _ = try await client.decide("Ready?", record: "evidence")
  let usage = try await settledUsage(client)
  precondition(usage["active_calls"] == .integer(0))
  do {
    _ = try await client.call(["operation": "no such operation"] as JSONValue).collect()
    preconditionFailure("an unknown operation was accepted")
  } catch is UsageError {}
}
extension JSONValue {
  var objectValue: [String: JSONValue] {
    if case .object(let fields) = self { return fields }
    return [:]
  }
}

// Holds at its first record until released, ignoring cancellation.
private struct HeldSource: AsyncSequence, Sendable {
  typealias Element = Record
  let entered: Signal, released: Signal, returned: Signal
  struct AsyncIterator: AsyncIteratorProtocol {
    let source: HeldSource
    mutating func next() async -> Record? {
      await source.entered.fire()
      await source.released.wait()
      await source.returned.fire()
      return .text("late evidence")
    }
  }
  func makeAsyncIterator() -> AsyncIterator { AsyncIterator(source: self) }
}

/// Something only an async source holds, so its release shows the source was released.
private final class SourceToken: Sendable {}
private struct TokenSource: AsyncSequence, Sendable {
  typealias Element = String
  let token: SourceToken
  struct AsyncIterator: AsyncIteratorProtocol {
    mutating func next() async -> String? { nil }
  }
  func makeAsyncIterator() -> AsyncIterator { AsyncIterator() }
}

// Feature: cancelling a stream while the caller's source holds, or dropping one unfinished or
// never read, stops its call and releases its source without waiting for the source or for the
// dropping task.
func heldInputCleanup(_ mode: String) async throws {
  let client = try Client(.init(backend: .stub, batch: 1))
  if mode == "unread" {
    weak var released: SourceToken?
    do {
      let token = SourceToken()
      released = token
      let rows = client.decide("Ready?", records: TokenSource(token: token))
      withExtendedLifetime(rows) {}
    }
    precondition(released == nil, "an unread async stream kept its source alive")
  } else if mode == "drop" {
    var iterator: DecideRows<String>.AsyncIterator? =
      client.decide("Ready?", records: ["one", "two", "three"]).makeAsyncIterator()
    let first = try await iterator?.next()
    precondition(first?.position == 1)
    iterator = nil
  } else {
    let entered = Signal()
    let released = Signal()
    let returned = Signal()
    let rows = client.decide(
      "Ready?", records: HeldSource(entered: entered, released: released, returned: returned))
    let pending = Task { try await rows.makeAsyncIterator().next() }
    await entered.wait()
    rows.cancel()
    do {
      _ = try await pending.value
      preconditionFailure("a cancelled stream returned a row")
    } catch { guard error is CancellationError else { throw error } }
    let usage = try await settledUsage(client)
    precondition(usage["active_calls"] == .integer(0), "the call outlived its cancel")
    await released.fire()
    await returned.wait()
  }
  let usage = try await settledUsage(client)
  precondition(usage["active_calls"] == .integer(0), "a dropped stream left its call running")
  print("held input released after the call stopped")
}

private actor StreamBarrier {
  private var entered = 0
  private var waiters: [CheckedContinuation<Void, Never>] = []
  func arrive() async {
    entered += 1
    if entered == 100 {
      for waiter in waiters { waiter.resume() }
      waiters.removeAll()
    } else {
      await withCheckedContinuation { waiters.append($0) }
    }
  }
}
private struct BarrierRecords: AsyncSequence, Sendable {
  typealias Element = Record
  let barrier: StreamBarrier
  struct AsyncIterator: AsyncIteratorProtocol {
    let barrier: StreamBarrier
    var index = 0
    mutating func next() async -> Record? {
      if index == 0 { await barrier.arrive() }
      guard index < 10 else { return nil }
      defer { index += 1 }
      return .text("record \(index)")
    }
  }
  func makeAsyncIterator() -> AsyncIterator { AsyncIterator(barrier: barrier) }
}

// Feature: 100 streams can all wait for their callers' records at once, since waiting for a
// record holds no thread.
func concurrentStreams() async throws {
  let client = try Client(.init(backend: .stub, batch: 1))
  let barrier = StreamBarrier()
  let received = try await withThrowingTaskGroup(of: Int.self) { group in
    for _ in 0..<100 {
      group.addTask {
        let rows = try await client.decide("Ready?", records: BarrierRecords(barrier: barrier))
          .collect()
        precondition(rows.map(\.position) == Array(1...10))
        return rows.count
      }
    }
    return try await group.reduce(0, +)
  }
  precondition(received == 1000)
}
