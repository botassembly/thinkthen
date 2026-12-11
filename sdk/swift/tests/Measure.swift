import Foundation
import ThinkThen

#if canImport(Darwin)
  import Darwin
#elseif canImport(Glibc)
  import Glibc
#endif

/// The process's live threads, or nil where this check cannot count them.
func liveThreads() -> Int? {
  #if canImport(Darwin)
    var list: thread_act_array_t?
    var count: mach_msg_type_number_t = 0
    guard task_threads(mach_task_self_, &list, &count) == KERN_SUCCESS, let list else { return nil }
    for index in 0..<Int(count) { mach_port_deallocate(mach_task_self_, list[index]) }
    vm_deallocate(
      mach_task_self_, vm_address_t(UInt(bitPattern: list)),
      vm_size_t(Int(count) * MemoryLayout<thread_t>.stride))
    return Int(count)
  #else
    return try? FileManager.default.contentsOfDirectory(atPath: "/proc/self/task").count
  #endif
}

func measure(_ name: String, _ value: some CustomStringConvertible) {
  print("MEASURE \(name): \(value)")
}

/// Wait for the parent to write one byte, without holding a thread of the cooperative pool.
func parentSays() async {
  await withCheckedContinuation { continuation in
    DispatchQueue.global().async {
      _ = FileHandle.standardInput.readData(ofLength: 1)
      continuation.resume()
    }
  }
}

// Feature: rows per second through one stream on the stub backend, best of three.
func measureRows() async throws {
  let client = try Client(.init(backend: .stub))
  let records = [String](repeating: "alpha", count: 20_000)
  var best = 0.0
  for _ in 0..<3 {
    let start = ContinuousClock.now
    var count = 0
    for try await row in client.decide("Ready?", records: records) {
      precondition(row.isAnswered)
      count += 1
    }
    precondition(count == records.count)
    let elapsed = ContinuousClock.now - start
    let seconds = Double(elapsed.components.seconds) + Double(elapsed.components.attoseconds) / 1e18
    best = max(best, Double(count) / seconds)
  }
  measure("rows per second, stub, 20000 rows, best of 3", Int(best))
  best = 0
  for _ in 0..<3 {
    let start = ContinuousClock.now
    var count = 0
    let sequence = AsyncStream { continuation in
      for record in records { continuation.yield(record) }
      continuation.finish()
    }
    for try await row in client.decide("Ready?", records: sequence) {
      precondition(row.isAnswered)
      count += 1
    }
    precondition(count == records.count)
    let elapsed = ContinuousClock.now - start
    let seconds = Double(elapsed.components.seconds) + Double(elapsed.components.attoseconds) / 1e18
    best = max(best, Double(count) / seconds)
  }
  measure("rows per second, stub, 20000 rows sent one at a time from an async sequence", Int(best))
}

// Feature: open streams hold no thread while nobody reads them.
func measureOpenStreams() async throws {
  let client = try Client(.init(backend: .stub))
  let before = liveThreads()
  var open: [DecideRows<String>.AsyncIterator] = []
  for _ in 0..<100 {
    let iterator = client.decide("Ready?", records: ["alpha", "beta"]).makeAsyncIterator()
    let first = try await iterator.next()
    precondition(first != nil)
    open.append(iterator)
  }
  if let before, let during = liveThreads() {
    measure("100 open streams: added threads", during - before)
  }
  for iterator in open {
    let second = try await iterator.next()
    let end = try await iterator.next()
    precondition(second != nil && end == nil)
  }
}

// Feature: 100 reads waiting on a held backend leave other tasks running, and cancelling
// their tasks ends every wait. The parent writes a byte once the backend holds all 100.
func measureWaitingReads(_ url: String) async throws {
  let client = try Client(
    .init(
      url: URL(string: url)!, apiKey: APIKey("loopback-test-key"),
      retry: .init(maxRetries: 0, initialBackoff: .milliseconds(1), attemptTimeout: .seconds(60))))
  let before = liveThreads()
  let reads = (0..<100).map { _ in
    Task { try await client.decide("Ready?", record: "alpha") }
  }
  // print buffers when standard output is a pipe; the parent waits for this line.
  FileHandle.standardOutput.write(Data("reading\n".utf8))
  await parentSays()
  if let before, let during = liveThreads() {
    measure("100 waiting async reads: added threads", during - before)
  }
  // Other tasks still run: more of them than the cooperative pool has threads, each
  // needing a turn on it after the reads began waiting.
  let others = try await withThrowingTaskGroup(of: Int.self) { group in
    for index in 0..<1000 {
      group.addTask {
        await Task.yield()
        return index
      }
    }
    return try await group.reduce(0, +)
  }
  precondition(others == 499_500)
  measure("other tasks while 100 reads wait", "1000 finished")
  let start = ContinuousClock.now
  for read in reads { read.cancel() }
  var cancelled = 0
  for read in reads {
    do {
      _ = try await read.value
    } catch is CancellationError { cancelled += 1 }
  }
  precondition(cancelled == reads.count, "a held read was not cancelled")
  let elapsed = ContinuousClock.now - start
  measure(
    "cancel 100 waiting reads: milliseconds",
    elapsed.components.seconds * 1000
      + elapsed.components.attoseconds / 1_000_000_000_000_000)
}
