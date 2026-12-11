import Foundation

/// A backend name. New backends do not change the type's public shape.
public struct Backend: RawRepresentable, Sendable, Codable, Hashable {
  /// The stable wire spelling; names from newer engines remain representable.
  public let rawValue: String
  /// Preserve a stable name, including a name added by a newer engine.
  public init(rawValue: String) { self.rawValue = rawValue }
  /// The systemOne value.
  public static let systemOne = Self(rawValue: "systemone")
  /// The openAI value.
  public static let openAI = Self(rawValue: "openai")
  /// The stub value.
  public static let stub = Self(rawValue: "stub")
}
/// A function name, including functions added by a newer engine.
public struct FunctionName: RawRepresentable, Sendable, Codable, Hashable {
  /// The stable wire spelling; names from newer engines remain representable.
  public let rawValue: String
  /// Preserve a stable name, including a name added by a newer engine.
  public init(rawValue: String) { self.rawValue = rawValue }
  /// The decide value.
  public static let decide = Self(rawValue: "decide")
  /// The choose value.
  public static let choose = Self(rawValue: "choose")
  /// The tag value.
  public static let tag = Self(rawValue: "tag")
  /// The score value.
  public static let score = Self(rawValue: "score")
  /// The filter value.
  public static let filter = Self(rawValue: "filter")
  /// The rank value.
  public static let rank = Self(rawValue: "rank")
  /// The find value.
  public static let find = Self(rawValue: "find")
  /// The recognize value.
  public static let recognize = Self(rawValue: "recognize")
  /// The relate value.
  public static let relate = Self(rawValue: "relate")
  /// The annotate value.
  public static let annotate = Self(rawValue: "annotate")
}
/// Any JSON value, such as a request for the general call or one of its results.
public enum JSONValue: Sendable, Codable, Equatable, Hashable, ExpressibleByStringLiteral,
  ExpressibleByBooleanLiteral, ExpressibleByIntegerLiteral, ExpressibleByFloatLiteral,
  ExpressibleByArrayLiteral, ExpressibleByDictionaryLiteral
{
  public init(stringLiteral value: String) { self = .string(value) }
  public init(booleanLiteral value: Bool) { self = .bool(value) }
  public init(integerLiteral value: Int64) { self = .integer(value) }
  public init(floatLiteral value: Double) { self = .number(value) }
  public init(arrayLiteral elements: JSONValue...) { self = .array(elements) }
  public init(dictionaryLiteral elements: (String, JSONValue)...) {
    self = .object(Dictionary(elements, uniquingKeysWith: { _, last in last }))
  }
  /// A JSON null value.
  case null
  /// A JSON boolean value.
  case bool(Bool)
  /// A string value.
  case string(String)
  /// A floating-point JSON number.
  case number(Double)
  /// A signed integer without conversion through Double.
  case integer(Int64)
  /// An unsigned integer without conversion through Double.
  case unsigned(UInt64)
  /// A JSON array stored as one structured value.
  case array([JSONValue])
  /// A JSON object whose members retain their types.
  case object([String: JSONValue])
  /// Decode this value from its canonical JSON representation.
  public init(from decoder: any Decoder) throws {
    let c = try decoder.singleValueContainer()
    if c.decodeNil() {
      self = .null
    } else if let x = try? c.decode(Bool.self) {
      self = .bool(x)
    } else if let x = try? c.decode(String.self) {
      self = .string(x)
    } else if let x = try? c.decode(Int64.self) {
      self = .integer(x)
    } else if let x = try? c.decode(UInt64.self) {
      self = .unsigned(x)
    } else if let x = try? c.decode(Double.self) {
      self = .number(x)
    } else if let x = try? c.decode([JSONValue].self) {
      self = .array(x)
    } else {
      self = .object(try c.decode([String: JSONValue].self))
    }
  }
  /// Encode this value in its canonical JSON representation.
  public func encode(to encoder: any Encoder) throws {
    var c = encoder.singleValueContainer()
    switch self {
    case .null: try c.encodeNil()
    case .bool(let x): try c.encode(x)
    case .string(let x): try c.encode(x)
    case .number(let x): try c.encode(x)
    case .integer(let x): try c.encode(x)
    case .unsigned(let x): try c.encode(x)
    case .array(let x): try c.encode(x)
    case .object(let x): try c.encode(x)
    }
  }
}
/// The typed Record value exchanged with the engine.
public enum Record: Sendable, Codable, Equatable, Hashable, ExpressibleByStringLiteral {
  /// Create a value from a string literal.
  public init(stringLiteral value: String) { self = .text(value) }
  /// An unstructured text record.
  case text(String)
  /// A structured JSON record.
  case json(JSONValue)
  /// A missing record that the engine reports as a failed row.
  case missing
  /// Report a value that could not be encoded.
  public static func encoding<T: Encodable>(_ value: T) throws -> Record {
    do {
      return .json(try JSONDecoder().decode(JSONValue.self, from: JSONEncoder().encode(value)))
    } catch { throw layerError("usage.argument") }
  }
}
/// The typed RecordID value exchanged with the engine.
public enum RecordID: Sendable, Codable, Equatable, Hashable {
  /// A string value.
  case string(String)
  /// A signed integer without conversion through Double.
  case integer(Int64)
  /// An unsigned integer without conversion through Double.
  case unsigned(UInt64)
  /// Decode this value from its canonical JSON representation.
  public init(from decoder: any Decoder) throws {
    let c = try decoder.singleValueContainer()
    if let x = try? c.decode(String.self) {
      self = .string(x)
    } else if let x = try? c.decode(Int64.self) {
      self = .integer(x)
    } else {
      self = .unsigned(try c.decode(UInt64.self))
    }
  }
  /// Encode this value in its canonical JSON representation.
  public func encode(to encoder: any Encoder) throws {
    var c = encoder.singleValueContainer()
    switch self {
    case .string(let x): try c.encode(x)
    case .integer(let x): try c.encode(x)
    case .unsigned(let x): try c.encode(x)
    }
  }
}
/// The typed Threshold value exchanged with the engine.
public enum Threshold: Sendable, Codable, Equatable, Hashable,
  ExpressibleByFloatLiteral, ExpressibleByIntegerLiteral
{
  /// A single numeric threshold.
  case value(Double)
  /// Low and high thresholds with an unsure band between them.
  case band(low: Double, high: Double)
  /// Create a numeric threshold from a literal.
  public init(floatLiteral value: Double) { self = .value(value) }
  /// Create a numeric threshold from a literal.
  public init(integerLiteral value: Int) { self = .value(Double(value)) }
  private enum Keys: String, CodingKey { case low, high }
  /// Decode this value from its canonical JSON representation.
  public init(from decoder: any Decoder) throws {
    if let x = try? decoder.singleValueContainer().decode(Double.self) {
      self = .value(x)
    } else {
      let c = try decoder.container(keyedBy: Keys.self)
      self = .band(
        low: try c.decode(Double.self, forKey: .low), high: try c.decode(Double.self, forKey: .high)
      )
    }
  }
  /// Encode this value in its canonical JSON representation.
  public func encode(to encoder: any Encoder) throws {
    switch self {
    case .value(let x):
      var c = encoder.singleValueContainer()
      try c.encode(x)
    case .band(let low, let high):
      var c = encoder.container(keyedBy: Keys.self)
      try c.encode(low, forKey: .low)
      try c.encode(high, forKey: .high)
    }
  }
}
/// The typed APIKey value exchanged with the engine.
public struct APIKey: Sendable, Equatable, CustomStringConvertible, CustomDebugStringConvertible,
  CustomReflectable
{
  let value: String
  /// Create this value from its typed fields.
  public init(_ value: String) { self.value = value }
  /// A readable value summary; credentials remain redacted.
  public var description: String { "<redacted>" }
  /// The redacted diagnostic representation.
  public var debugDescription: String { description }
  /// A reflection view that never reveals the credential.
  public var customMirror: Mirror { Mirror(self, children: ["value": "<redacted>"]) }
}
/// Optional retry overrides. Omitted fields use the engine's own defaults.
public struct RetryPolicy: Sendable, Codable, Equatable, Hashable {
  /// The retry count after the initial attempt.
  public let maxRetries: Int?, initialBackoff: Duration?, attemptTimeout: Duration?
  /// Create this value from its typed fields.
  public init(
    maxRetries: Int? = nil, initialBackoff: Duration? = nil, attemptTimeout: Duration? = nil
  ) {
    self.maxRetries = maxRetries
    self.initialBackoff = initialBackoff
    self.attemptTimeout = attemptTimeout
  }
  enum CodingKeys: String, CodingKey {
    case maxRetries = "max_retries"
    case initialBackoff = "initial_backoff_ms"
    case attemptTimeout = "attempt_timeout_ms"
  }
  /// Decode this value from its canonical JSON representation.
  public init(from decoder: any Decoder) throws {
    let c = try decoder.container(keyedBy: CodingKeys.self)
    maxRetries = try c.decodeIfPresent(Int.self, forKey: .maxRetries)
    initialBackoff = try c.decodeIfPresent(Double.self, forKey: .initialBackoff).map {
      .microseconds($0 * 1000)
    }
    attemptTimeout = try c.decodeIfPresent(Double.self, forKey: .attemptTimeout).map {
      .microseconds($0 * 1000)
    }
  }
  /// Encode the times in milliseconds as written; the library refuses a time it cannot use.
  public func encode(to encoder: any Encoder) throws {
    func milliseconds(_ value: Duration) -> Double {
      Double(value.components.seconds) * 1000 + Double(value.components.attoseconds) / 1e15
    }
    var c = encoder.container(keyedBy: CodingKeys.self)
    try c.encodeIfPresent(maxRetries, forKey: .maxRetries)
    try c.encodeIfPresent(initialBackoff.map(milliseconds), forKey: .initialBackoff)
    try c.encodeIfPresent(attemptTimeout.map(milliseconds), forKey: .attemptTimeout)
  }
}
/// The typed Settings value exchanged with the engine.
public struct Settings: Sendable, Codable, Equatable, CustomStringConvertible,
  CustomDebugStringConvertible, CustomReflectable
{
  /// The backend; nil lets the library choose it.
  public let backend: Backend?
  /// The remaining client settings.
  public let url: URL?, model: String?, apiKey: APIKey?, batch: Int?, retry: RetryPolicy?
  /// Client send allowance; nil is unlimited and zero forbids sends.
  public let maxRequests: UInt64?
  /// Create this value from its typed fields.
  public init(
    backend: Backend? = nil, url: URL? = nil, model: String? = nil, apiKey: APIKey? = nil,
    batch: Int? = nil, maxRequests: UInt64? = nil, retry: RetryPolicy? = nil
  ) {
    self.backend = backend
    self.url = url
    self.model = model
    self.apiKey = apiKey
    self.batch = batch
    self.maxRequests = maxRequests
    self.retry = retry
  }
  enum CodingKeys: String, CodingKey {
    case backend, url, model, batch, retry
    case apiKey = "api_key"
    case maxRequests = "max_requests"
  }
  /// Decode this value from its canonical JSON representation.
  public init(from decoder: any Decoder) throws {
    let c = try decoder.container(keyedBy: CodingKeys.self)
    backend = try c.decodeIfPresent(Backend.self, forKey: .backend)
    url = try c.decodeIfPresent(URL.self, forKey: .url)
    model = try c.decodeIfPresent(String.self, forKey: .model)
    apiKey = try c.decodeIfPresent(String.self, forKey: .apiKey).map(APIKey.init)
    batch = try c.decodeIfPresent(Int.self, forKey: .batch)
    maxRequests = try c.decodeIfPresent(UInt64.self, forKey: .maxRequests)
    retry = try c.decodeIfPresent(RetryPolicy.self, forKey: .retry)
  }
  /// Encode every setting but the key, which never leaves the client.
  public func encode(to encoder: any Encoder) throws {
    var c = encoder.container(keyedBy: CodingKeys.self)
    try c.encodeIfPresent(backend, forKey: .backend)
    try c.encodeIfPresent(url, forKey: .url)
    try c.encodeIfPresent(model, forKey: .model)
    try c.encodeIfPresent(batch, forKey: .batch)
    try c.encodeIfPresent(maxRequests, forKey: .maxRequests)
    try c.encodeIfPresent(retry, forKey: .retry)
  }
  /// The settings as the library reads them, the key included.
  func wire() throws -> JSONValue {
    var fields = try JSONDecoder().decode(JSONValue.self, from: JSONEncoder().encode(self)).object
    if let apiKey { fields["api_key"] = .string(apiKey.value) }
    return .object(fields)
  }
  /// A readable value summary; credentials remain redacted.
  public var description: String { "Settings(apiKey: <redacted>)" }
  /// The redacted diagnostic representation.
  public var debugDescription: String { description }
  /// A reflection view that never reveals the credential.
  public var customMirror: Mirror { Mirror(self, children: ["apiKey": "<redacted>"]) }
}
