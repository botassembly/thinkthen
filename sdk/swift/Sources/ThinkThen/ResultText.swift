import Foundation

extension JSONValue {
  var object: [String: JSONValue] {
    if case .object(let value) = self { return value }
    return [:]
  }
  var string: String? {
    if case .string(let value) = self { return value }
    return nil
  }
  var array: [JSONValue] {
    if case .array(let value) = self { return value }
    return []
  }
  var int: Int? {
    switch self {
    case .integer(let x): Int(exactly: x)
    case .unsigned(let x): Int(exactly: x)
    default: nil
    }
  }
}
func decodeJSON<T: Decodable>(_ type: T.Type, _ value: JSONValue?, _ decoder: JSONDecoder) throws
  -> T
{
  guard let value else { throw internalFault("a row lacks a field its function needs") }
  return try decoder.decode(type, from: JSONEncoder().encode(value))
}
func utf8Before(_ left: String, _ right: String) -> Bool {
  left.utf8.lexicographicallyPrecedes(right.utf8)
}
func expandedEntry(_ entry: JSONValue, parent: JSONValue) -> JSONValue {
  var own = parent.object
  for key in ["answer", "probability", "error", "detail"] { own.removeValue(forKey: key) }
  for (key, value) in entry.object { own[key] = value }
  return .object(own)
}
func firstFailedResult(_ value: JSONValue) -> JSONValue? {
  let fields = value.object
  if fields["status"]?.string == "failed" { return value }
  if fields["function"]?.string == "annotate" {
    let entries = fields["answer"]?.object ?? [:]
    for key in entries.keys.sorted(by: utf8Before) {
      if let entry = entries[key],
        let failed = firstFailedResult(expandedEntry(entry, parent: value))
      {
        return failed
      }
    }
  }
  return nil
}
/// The core's text for a row: its answer, unsure, or failed and the reason.
func rowText(_ row: JSONValue) -> String {
  guard case .success(let native) = Native.loaded, let json = try? JSONEncoder().encode(row) else {
    return ""
  }
  return native.text(json)
}
