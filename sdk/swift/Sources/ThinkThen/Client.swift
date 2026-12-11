import Foundation

/// A client: its settings, admitted once, shared by every call and every task.
public final class Client: Sendable {
  let pointer: Pointer
  private let native: Native
  /// Open a client. The library checks the settings; unset ones come from the environment.
  public init(_ settings: Settings) throws {
    native = try Native.loaded.get()
    let options = JSONValue.object([
      "language": "swift", "offsets": "code_points", "settings": try settings.wire(),
    ])
    pointer = Pointer(value: try native.openClient(JSONEncoder().encode(options)))
  }
  /// Open a client; nil settings let the library choose them.
  public convenience init(
    backend: Backend? = nil, url: URL? = nil, model: String? = nil,
    apiKey: APIKey? = nil, batch: Int? = nil, maxRequests: UInt64? = nil, retry: RetryPolicy? = nil
  ) throws {
    try self.init(
      Settings(
        backend: backend, url: url, model: model, apiKey: apiKey, batch: batch,
        maxRequests: maxRequests, retry: retry)
    )
  }
  deinit { native.clientFree(pointer.value) }

  /// Run any operation the library offers, from a request such as
  /// `["operation": "describe"]`, and read each result as JSON. Records go in the request.
  /// Cancel the task, or the stream, to stop the call.
  public func call<Request: Encodable & Sendable>(_ request: Request) -> Rows<JSONValue> {
    let encoded = Result { () throws(any Error) -> Data in
      do { return try JSONEncoder().encode(request) } catch { throw layerError("usage.argument") }
    }
    return Rows { [self] in
      Driver(client: self, request: encoded, input: nil) { result, _ in result }
    }
  }

  /// The client's running totals since it opened.
  public var usage: Usage {
    do {
      let result = try native.report(pointer.value, Data(#"{"operation":"usage"}"#.utf8))
      return try JSONDecoder().decode(Usage.self, from: result)
    } catch {
      // The usage operation needs nothing the caller gives, so only a fault leads here.
      preconditionFailure("ThinkThen could not read its usage: \(error)")
    }
  }

  /// Rows of a typed question over the caller's records, each turned into the typed row.
  func rows<Q: SavedQuestion, E: Sendable>(
    _ question: Q, source: any RecordSource, name: String?, filter: Bool = false,
    decode: @escaping @Sendable (JSONValue, (any Sendable)?) throws -> E
  ) -> Rows<E> {
    let encoded = Result { () throws(any Error) -> Data in
      // A question of another function would give rows Swift cannot read as Q's.
      if let actual = question.definition.object["function"]?.string, actual != Q.function.rawValue
      {
        throw layerError("usage.argument")
      }
      var request: [String: JSONValue] = ["operation": "ask", "question": question.definition]
      if let name { request["name"] = .string(name) }
      // A filter's failed rows come too, each in its place, so each read settles every record
      // before it.
      if filter { request["kept_and_failed"] = .bool(true) }
      return try encodedQuestion(request)
    }
    return Rows { [self] in
      Driver(client: self, request: encoded, input: source, filter: filter, decode: decode)
    }
  }
  /// The one row of a one-record call; a failed row throws `Failed`.
  func single<F: FunctionShape, Item: Sendable>(_ rows: Rows<Row<F, Item>>) async throws -> Row<
    F, Item
  > {
    let iterator = rows.makeAsyncIterator()
    guard let first = try await iterator.next(), try await iterator.next() == nil else {
      throw internalFault("one record did not give exactly one row")
    }
    if first.isFailed, let failure = first.error {
      throw Failed(failure, rows: [first.erased])
    }
    return first
  }
}

// Swift has no negative generic constraint for Encodable & Sendable except Array.
// Check the host value at the one-record boundary, including generic forwarding;
// a collection used as a record in records: remains the library's to judge.
private protocol RecordArray {}
extension Array: RecordArray {}
func requireSingleRecord<T>(_ record: T, function: FunctionName) throws {
  if record is any RecordArray { throw layerError("usage.record-kind", function: function) }
}

/// A request that holds questions, as JSON. JSON cannot carry an infinite or NaN threshold, so
/// Swift names that site and the core refuses it in its own words.
func encodedQuestion(_ request: some Encodable) throws -> Data {
  do {
    return try JSONEncoder().encode(request)
  } catch EncodingError.invalidValue(let value, _) where value is Double {
    throw layerError("usage.threshold", site: "nonfinite_threshold")
  } catch {
    throw layerError("usage.question")
  }
}
