import Foundation

public enum Status: String, Sendable, Codable { case answered, unsure, failed }

public protocol FunctionShape: Sendable {
  associatedtype Answer: Sendable
  associatedtype Detail: Sendable & Codable & Equatable & Hashable
  static var function: FunctionName { get }
  static func decodeAnswer(_ data: Data, using decoder: JSONDecoder) throws -> Answer
}
extension FunctionShape where Answer: Decodable {
  public static func decodeAnswer(_ data: Data, using decoder: JSONDecoder) throws -> Answer {
    try decoder.decode(Answer.self, from: data)
  }
}
public struct Source: Sendable, Codable, Equatable, Hashable {
  public let questionIdentity: String
  public let backend: Backend
  public let model: String?
  public let name: String?
  enum CodingKeys: String, CodingKey {
    case questionIdentity = "question_identity"
    case backend, model, name
  }
}

/// The typed result and its retained caller record. Equality never reads the record.
public struct Row<F: FunctionShape, Item: Sendable>: Sendable, Encodable, Equatable, Hashable,
  CustomStringConvertible, CustomDebugStringConvertible
{
  public let item: Item
  public let position: Int
  public let id: RecordID?
  public let source: Source
  public let status: Status
  public let probability: Double?
  public let error: RowFailure?
  public let detail: F.Detail?
  private let value: F.Answer?
  // The owned nine-field engine value is the equality key. Native span indexes
  // are projection views; neither they nor the caller's item enter this key.
  let saved: JSONValue
  public var function: FunctionName { F.function }
  public var isAnswered: Bool { status == .answered }
  public var isUnsure: Bool { status == .unsure }
  public var isFailed: Bool { status == .failed }
  /// The answer, or the row's uncertainty or failure: the core gives an answered row its
  /// answer, an unsure row its probability and a failed row its error.
  public var answer: F.Answer {
    get throws {
      if let value { return value }
      if let error { throw Failed(error, rows: [erased]) }
      throw Unsure(probability: probability ?? 0, row: erased)
    }
  }
  @discardableResult public func throwIfFailed() throws -> Self {
    if let failed = firstFailedResult(saved) {
      let failure = try decodeJSON(RowFailure.self, failed.object["error"], JSONDecoder())
      let failedFunction = try decodeJSON(
        FunctionName.self, failed.object["function"], JSONDecoder())
      let row = AnyRow(
        item: item, function: failedFunction, position: position, id: id, source: source,
        status: .failed, probability: nil, error: failure, saved: failed)
      throw Failed(failure, rows: [row])
    }
    return self
  }
  var erased: AnyRow {
    AnyRow(
      item: item, function: function, position: position, id: id, source: source,
      status: status, probability: probability, error: error, saved: saved)
  }
  init(saved: JSONValue, item: Item, decoder: JSONDecoder) throws {
    self.saved = saved
    self.item = item
    let fields = saved.object
    position = try decodeJSON(Int.self, fields["position"], decoder)
    id = try fields["id"].map { try decodeJSON(RecordID.self, $0, decoder) }
    source = try decodeJSON(Source.self, fields["source"], decoder)
    status = try decodeJSON(Status.self, fields["status"], decoder)
    probability = try fields["probability"].map { try decodeJSON(Double.self, $0, decoder) }
    error = try fields["error"].map { try decodeJSON(RowFailure.self, $0, decoder) }
    detail = try fields["detail"].map { try decodeJSON(F.Detail.self, $0, decoder) }
    let answer = try JSONEncoder().encode(fields["answer"] ?? .null)
    value = try status == .answered ? .some(F.decodeAnswer(answer, using: decoder)) : nil
  }
  public func encode(to encoder: any Encoder) throws { try saved.encode(to: encoder) }
  public static func == (lhs: Self, rhs: Self) -> Bool { lhs.saved == rhs.saved }
  public func hash(into hasher: inout Hasher) { hasher.combine(saved) }
  public var description: String { rowText(saved) }
  public var debugDescription: String { description }
}

/// A result whose original record type is erased for a shared error catch.
public struct AnyRow: Sendable, Encodable, Equatable, Hashable, CustomStringConvertible,
  CustomDebugStringConvertible
{
  public let item: any Sendable
  public let function: FunctionName
  public let position: Int
  public let id: RecordID?
  public let source: Source
  public let status: Status
  public let probability: Double?
  public let error: RowFailure?
  let saved: JSONValue
  public var isAnswered: Bool { status == .answered }
  public var isUnsure: Bool { status == .unsure }
  public var isFailed: Bool { status == .failed }
  init(
    item: any Sendable, function: FunctionName, position: Int, id: RecordID?, source: Source,
    status: Status, probability: Double?, error: RowFailure?, saved: JSONValue
  ) {
    self.item = item
    self.function = function
    self.position = position
    self.id = id
    self.source = source
    self.status = status
    self.probability = probability
    self.error = error
    self.saved = saved
  }
  /// A row the library wrote, with the caller's record it answers.
  init(saved: JSONValue, item: (any Sendable)?) throws {
    let decoder = JSONDecoder()
    let fields = saved.object
    self.init(
      item: item ?? JSONValue.null,
      function: try decodeJSON(FunctionName.self, fields["function"], decoder),
      position: try decodeJSON(Int.self, fields["position"], decoder),
      id: try fields["id"].map { try decodeJSON(RecordID.self, $0, decoder) },
      source: try decodeJSON(Source.self, fields["source"], decoder),
      status: try decodeJSON(Status.self, fields["status"], decoder),
      probability: try fields["probability"].map { try decodeJSON(Double.self, $0, decoder) },
      error: try fields["error"].map { try decodeJSON(RowFailure.self, $0, decoder) },
      saved: saved)
  }
  public var description: String { rowText(saved) }
  public var debugDescription: String { description }
  public func encode(to encoder: any Encoder) throws { try saved.encode(to: encoder) }
  public static func == (lhs: Self, rhs: Self) -> Bool { lhs.saved == rhs.saved }
  public func hash(into hasher: inout Hasher) { hasher.combine(saved) }
}
public enum NoDetail: Sendable, Codable, Equatable, Hashable {
  public init(from decoder: any Decoder) throws {
    throw DecodingError.dataCorrupted(
      .init(codingPath: decoder.codingPath, debugDescription: "This function has no detail"))
  }
  public func encode(to encoder: any Encoder) throws { switch self {} }
}
