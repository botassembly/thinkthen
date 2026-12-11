import Foundation

/// An error code the library supplies. Compare it with a string literal of the code.
public struct ErrorCode: RawRepresentable, Sendable, Codable, Hashable, CustomStringConvertible,
  ExpressibleByStringLiteral
{
  /// The code's text.
  public let rawValue: String
  /// Keep any code, including one a newer library adds.
  public init(rawValue: String) { self.rawValue = rawValue }
  /// A code written as a string literal.
  public init(stringLiteral value: String) { self.rawValue = value }
  public var description: String { rawValue }
}

/// A failed result's diagnostic.
public struct RowFailure: Sendable, Codable, Equatable, Hashable, CustomStringConvertible {
  public let code: ErrorCode
  public let message: String
  public let httpStatus: Int?
  public init(code: ErrorCode, message: String, httpStatus: Int? = nil) {
    self.code = code
    self.message = message
    self.httpStatus = httpStatus
  }
  enum CodingKeys: String, CodingKey {
    case code, message
    case httpStatus = "http_status"
  }
  public var description: String { "\(code): \(message)" }
}

/// There was no answer to read: `Unsure` or `Failed`.
public protocol NoAnswer: Error {}
/// Every error ThinkThen raises, except Swift's own `CancellationError`.
public protocol ThinkThenError: Error, Sendable {
  var code: ErrorCode { get }
  var message: String { get }
  var httpStatus: Int? { get }
}
/// The caller's mistake: fix the question, the arguments or the input.
public struct UsageError: ThinkThenError, LocalizedError {
  public let code: ErrorCode
  public let message: String
  public let httpStatus: Int?
  public var errorDescription: String? { message }
  public init(code: ErrorCode, message: String, httpStatus: Int? = nil) {
    self.code = code
    self.message = message
    self.httpStatus = httpStatus
  }
}
/// A set-up problem: the key, the library or the local machine.
public struct SetupError: ThinkThenError, LocalizedError {
  public let code: ErrorCode
  public let message: String
  public let httpStatus: Int?
  public var errorDescription: String? { message }
  public init(code: ErrorCode, message: String, httpStatus: Int? = nil) {
    self.code = code
    self.message = message
    self.httpStatus = httpStatus
  }
}
/// A backend that failed, refused or answered badly, for the whole call.
public struct BackendError: ThinkThenError, LocalizedError {
  public let code: ErrorCode
  public let message: String
  public let httpStatus: Int?
  public var errorDescription: String? { message }
  public init(code: ErrorCode, message: String, httpStatus: Int? = nil) {
    self.code = code
    self.message = message
    self.httpStatus = httpStatus
  }
}
/// A fault in ThinkThen.
public struct InternalError: ThinkThenError, LocalizedError {
  public let code: ErrorCode
  public let message: String
  public let httpStatus: Int?
  public var errorDescription: String? { message }
  public init(code: ErrorCode, message: String, httpStatus: Int? = nil) {
    self.code = code
    self.message = message
    self.httpStatus = httpStatus
  }
}
/// The answer is not sure.
public struct Unsure: NoAnswer, Sendable {
  public let probability: Double
  public let row: AnyRow
}
/// A record that failed, with the failed rows.
public struct Failed: ThinkThenError, NoAnswer, LocalizedError {
  public let code: ErrorCode
  public let message: String
  public let httpStatus: Int?
  public let rows: [AnyRow]
  public var errorDescription: String? { message }
  init(_ failure: RowFailure, rows: [AnyRow]) {
    code = failure.code
    message = failure.message
    httpStatus = failure.httpStatus
    self.rows = rows
  }
}

/// An error as the library writes it. Its class chooses the Swift type.
struct ErrorWire: Decodable {
  let code: ErrorCode
  let `class`: String
  let message: String
  let httpStatus: Int?
  let failed: [JSONValue]?
  enum CodingKeys: String, CodingKey {
    case code, `class`, message, failed
    case httpStatus = "http_status"
  }
  /// The Swift error for every class but "record", whose failed rows the caller pairs with its records.
  var error: any Error {
    switch self.class {
    case "usage": UsageError(code: code, message: message, httpStatus: httpStatus)
    case "setup": SetupError(code: code, message: message, httpStatus: httpStatus)
    case "backend": BackendError(code: code, message: message, httpStatus: httpStatus)
    case "cancelled": CancellationError()
    case "record":
      Failed(RowFailure(code: code, message: message, httpStatus: httpStatus), rows: [])
    default: InternalError(code: code, message: message, httpStatus: httpStatus)
    }
  }
}
/// An error carried through to the caller of a call that needs its failed rows.
struct RecordFailure: Error {
  let failure: RowFailure
  let rows: [JSONValue]
}

func errorFromJSON(_ data: Data) -> any Error {
  do {
    let wire = try JSONDecoder().decode(ErrorWire.self, from: data)
    // A kept-only filter ends with one error naming its failed rows; its class is its code's.
    if let rows = wire.failed {
      return RecordFailure(
        failure: RowFailure(code: wire.code, message: wire.message, httpStatus: wire.httpStatus),
        rows: rows)
    }
    return wire.error
  } catch { return internalFault("an error the library wrote cannot be read: \(error)") }
}

/// A result this layer cannot read. Only a fault in ThinkThen leads here.
func internalFault(_ message: String) -> InternalError {
  InternalError(code: "internal.bug", message: message)
}
