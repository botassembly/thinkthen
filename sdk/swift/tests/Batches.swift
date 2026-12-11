import Foundation
import Synchronization
import ThinkThen

// Feature: records the caller already holds go to the library at once, so a reader that
// pauses on rows costs no extra backend requests; records from an async sequence are sent as
// they come. Prints the rows read; the parent counts the backend's requests.
func slowBatches(_ url: String, fromSequence: Bool) async throws {
  let client = try Client(
    .init(
      backend: .systemOne, url: URL(string: url)!, apiKey: APIKey("loopback-test-key"), batch: 20,
      retry: .init(maxRetries: 0, initialBackoff: .milliseconds(1), attemptTimeout: .seconds(60))))
  let records = (0..<200).map { "record \($0)" }
  let rows =
    fromSequence
    ? client.decide(
      "Ready?",
      records: AsyncStream { continuation in
        for record in records { continuation.yield(record) }
        continuation.finish()
      })
    : client.decide("Ready?", records: records)
  var count = 0
  for try await row in rows {
    precondition(!row.isFailed)
    // Handle the first row of each batch slowly, longer than the library waits for input.
    if count % 20 == 0 { try await Task.sleep(for: .milliseconds(300)) }
    count += 1
  }
  print(count)
}

/// A record that counts how many of its kind are alive.
final class Tracked: Encodable, Sendable {
  static let live = Atomic<Int>(0)
  /// The most alive as the source made each record.
  static let peak = Atomic<Int>(0)
  let body: String
  init(_ body: String) {
    self.body = body
    Tracked.live.add(1, ordering: .sequentiallyConsistent)
  }
  deinit { Tracked.live.subtract(1, ordering: .sequentiallyConsistent) }
  func encode(to encoder: any Encoder) throws {
    var container = encoder.singleValueContainer()
    try container.encode(body)
  }
}

/// The records of a shared source case, made one at a time as they are asked for.
struct CaseRecords: AsyncSequence, Sendable {
  let count: Int, every: Int, from: Int
  let odd: String, even: String
  struct AsyncIterator: AsyncIteratorProtocol {
    let records: CaseRecords
    var n = 0
    mutating func next() async -> Tracked? {
      guard n < records.count else { return nil }
      n += 1
      _ = Tracked.peak.max(
        Tracked.live.load(ordering: .sequentiallyConsistent), ordering: .sequentiallyConsistent)
      if records.every > 0, n % records.every == records.from { return Tracked("") }
      let rule = n % 2 == 1 ? records.odd : records.even
      return Tracked(rule.replacingOccurrences(of: "{n}", with: String(n)))
    }
  }
  func makeAsyncIterator() -> AsyncIterator { AsyncIterator(records: self) }
}

// Feature: a filter over records made one at a time frees each record the call has settled, so
// it holds only the records in flight and the failed ones, even when it keeps none.
func sourceCase(_ url: String, _ path: String, _ backend: String) async throws {
  let data = try Data(contentsOf: URL(fileURLWithPath: path))
  let fixture = try JSONSerialization.jsonObject(with: data) as! [String: Any]
  let source = fixture["source"] as! [String: Any]
  let expected = fixture["expected"] as! [String: Any]
  let request = fixture["request"] as! [String: Any]
  let question = (request["question"] as! [String: Any])["question"] as! String
  let batch = (fixture["client"] as! [String: Any])["batch"] as! Int
  let records = CaseRecords(
    count: source["count"] as! Int, every: source["empty_every"] as? Int ?? 0,
    from: source["empty_from"] as? Int ?? 0,
    odd: source["odd"] as! String, even: source["even"] as! String)
  var kept = 0
  var peak = 0
  var failed: [Int] = []
  do {
    let client = try Client(
      backend: Backend(rawValue: backend), url: URL(string: url)!, model: "fixture-model",
      apiKey: APIKey("loopback-test-key"), batch: batch,
      retry: .init(maxRetries: 0, initialBackoff: .milliseconds(1), attemptTimeout: .seconds(60)))
    for try await record in client.filter(question, records: records) {
      precondition(record.body.hasPrefix("keep"), "kept \(record.body)")
      kept += 1
      peak = max(peak, Tracked.live.load(ordering: .sequentiallyConsistent))
    }
  } catch let error as Failed {
    precondition(error.code.rawValue == expected["error"] as? String, error.code.rawValue)
    failed = error.rows.map(\.position)
    let record = expected["failed_item"] as! String
    for row in error.rows {
      let body = (row.item as? Tracked)?.body
      precondition(body == record, "failed row \(row.position) lost its record")
    }
  }
  precondition(kept == expected["kept"] as! Int, "kept \(kept)")
  precondition(failed == expected["failed"] as! [Int], "failed \(failed)")
  peak = max(peak, Tracked.peak.load(ordering: .sequentiallyConsistent))
  precondition(peak <= expected["max_held"] as! Int, "\(peak) records held at once")
  var after = Tracked.live.load(ordering: .sequentiallyConsistent)
  for _ in 0..<100 where after > expected["held_after"] as! Int {
    try await Task.sleep(for: .milliseconds(10))
    after = Tracked.live.load(ordering: .sequentiallyConsistent)
  }
  precondition(after == expected["held_after"] as! Int, "\(after) records outlived the call")
  print("Swift source case on \(backend): at most \(peak) held")
}

// Feature: a backend that needs a key and has none is a set-up error, before any request.
func missingKey(_ url: String) async throws {
  do {
    let client = try Client(.init(backend: .systemOne, url: URL(string: url)!))
    _ = try await client.decide("Ready?", record: "alpha")
    preconditionFailure("a client with no key made a call")
  } catch let error as SetupError {
    precondition(error.code == "usage.key-missing", error.code.rawValue)
  }
  print("missing key: SetupError usage.key-missing")
}

// Feature: a backend that refuses the first request refuses the whole call: BackendError, with
// no failed rows.
func backendRefusal(_ url: String) async throws {
  let client = try Client(
    .init(
      backend: .systemOne, url: URL(string: url)!, apiKey: APIKey("loopback-test-key"), batch: 1,
      retry: .init(maxRetries: 0, initialBackoff: .milliseconds(1), attemptTimeout: .seconds(60))))
  do {
    _ = try await client.decide("Ready?", record: "alpha")
    preconditionFailure("a refused call gave an answer")
  } catch let error as BackendError {
    precondition(error.code == "backend.status" && error.httpStatus == 401, "\(error)")
  }
  print("refused call: BackendError backend.status 401")
}
