import Foundation

/// Named question definitions, supplied directly without function wrappers.
public struct AnnotationQuestions: Sendable, Encodable, Equatable, Hashable {
  public let definition: JSONValue
  public init(_ questions: [String: any SavedQuestion]) {
    definition = .object(questions.mapValues(\.definition))
  }
  /// Read named questions from JSON text, as the library admits them.
  public init(json: String) throws {
    let questions: JSONValue
    do { questions = try JSONDecoder().decode(JSONValue.self, from: Data(json.utf8)) } catch {
      throw layerError("usage.question")
    }
    // A name Swift would merge with another is refused before the library sees the set.
    try checkSavedNames(exactKeys(Data(json.utf8)))
    definition = .object(
      try toolbox(["operation": "toolbox", "questions": questions, "save": false]).questions)
  }
  public init(contentsOf url: URL) throws {
    try self.init(json: readSavedJSON(url))
  }
  public init(_ toolbox: Toolbox) { definition = toolbox.definitions }
  public func encode(to encoder: any Encoder) throws { try definition.encode(to: encoder) }
}

public struct Toolbox: Sendable, Encodable, Equatable, Hashable {
  let definitions: JSONValue
  public init(_ questions: [String: any SavedQuestion]) {
    definitions = .object(questions.mapValues(\.definition))
  }
  /// Read a toolbox from its saved JSON text.
  public init(json: String) throws {
    definitions = .object(try toolbox(["operation": "toolbox", "saved": .string(json)]).questions)
  }
  public init(contentsOf url: URL) throws {
    try self.init(json: readSavedJSON(url))
  }
  /// The toolbox's saved JSON text, as the library writes it.
  public func jsonString() throws -> String {
    guard let saved = try toolbox(["operation": "toolbox", "questions": definitions]).saved else {
      throw internalFault("the library saved no toolbox text")
    }
    return saved
  }
  public func write(to url: URL) throws {
    let json = try jsonString()
    do { try json.write(to: url, atomically: true, encoding: .utf8) } catch {
      throw fileFailure(error)
    }
  }
  public func encode(to encoder: any Encoder) throws {
    try JSONDecoder().decode(JSONValue.self, from: Data(jsonString().utf8)).encode(to: encoder)
  }
  /// The named question, which the library refuses in its own words when the toolbox has no
  /// such name, it asks another function, or its saved words are not `labels`, in order.
  private func select(_ name: String, function: String, labels: [String]? = nil) throws
    -> JSONValue
  {
    var selection: [String: JSONValue] = ["name": .string(name), "function": .string(function)]
    if let labels { selection["labels"] = .array(labels.map(JSONValue.string)) }
    _ = try toolbox([
      "operation": "toolbox", "questions": definitions, "save": false,
      "select": .object(selection),
    ])
    // The library admitted the selection; give the definition as this toolbox holds it.
    guard let question = exactValue(definitions.object, name) else {
      throw internalFault("the library selected a question this toolbox does not hold")
    }
    return question
  }
  public func decide(_ name: String) throws -> DecideQuestion {
    DecideQuestion(definition: try select(name, function: "decide"))
  }
  public func find(_ name: String) throws -> FindQuestion {
    FindQuestion(definition: try select(name, function: "find"))
  }
  public func recognize(_ name: String) throws -> RecognizeQuestion {
    RecognizeQuestion(definition: try select(name, function: "recognize"))
  }
  public func relate(_ name: String) throws -> RelateQuestion {
    RelateQuestion(definition: try select(name, function: "relate"))
  }
  public func filter(_ name: String) throws -> FilterQuestion {
    FilterQuestion(definition: try select(name, function: "filter"))
  }
  public func score(_ name: String) throws -> ScoreQuestion {
    ScoreQuestion(definition: try select(name, function: "score"))
  }
  public func rank(_ name: String) throws -> RankQuestion {
    RankQuestion(definition: try select(name, function: "rank"))
  }
  public func choose(_ name: String) throws -> ChooseQuestion<String> {
    ChooseQuestion(definition: try select(name, function: "choose"))
  }
  public func choose<E: RawRepresentable & CaseIterable & Hashable & Sendable>(
    _ name: String, choices: E.Type
  ) throws -> ChooseQuestion<E> where E.RawValue == String {
    ChooseQuestion(
      definition: try select(name, function: "choose", labels: E.allCases.map(\.rawValue)))
  }
  public func tag(_ name: String) throws -> TagQuestion<String> {
    TagQuestion(definition: try select(name, function: "tag"))
  }
  public func tag<E: RawRepresentable & CaseIterable & Hashable & Sendable>(
    _ name: String, labels: E.Type
  ) throws -> TagQuestion<E> where E.RawValue == String {
    TagQuestion(definition: try select(name, function: "tag", labels: E.allCases.map(\.rawValue)))
  }
}
/// Refuse a form entry whose saved words are not the enum's cases, in order, in the library's
/// words, since Swift could not read the entry's answers as the enum.
func checkDomain<E: RawRepresentable & CaseIterable>(
  _ definition: JSONValue, key: String, type: E.Type
) throws where E.RawValue == String {
  let saved =
    definition.object[key]?.array.map { $0.string ?? $0.object["name"]?.string ?? "" } ?? []
  guard saved.map({ Array($0.utf8) }) == E.allCases.map({ Array($0.rawValue.utf8) }) else {
    throw layerError("usage.question", site: "saved_domain")
  }
}

private func readSavedJSON(_ url: URL) throws -> String {
  do { return try String(contentsOf: url, encoding: .utf8) } catch { throw fileFailure(error) }
}
// The local file could not be read or written: a set-up problem with this machine.
private func fileFailure(_ error: any Error) -> SetupError {
  SetupError(code: "local.io", message: error.localizedDescription)
}

/// A question set as the toolbox operation gives it.
private struct SavedToolbox: Decodable {
  let questions: [String: JSONValue]
  let saved: String?
}
private func toolbox(_ request: [String: JSONValue]) throws -> SavedToolbox {
  let native = try Native.loaded.get()
  // Naming Swift lets the library word a refusal's hint with Swift's functions.
  var request = request
  request["language"] = .string("swift")
  let result = try native.report(nil, encodedQuestion(request))
  // The library admitted every name; refuse one Swift would merge with another.
  try checkSavedNames(exactKeys(result, member: "questions"))
  return try JSONDecoder().decode(SavedToolbox.self, from: result)
}

// Swift's String compares canonically equivalent names as equal, so its dictionaries merge
// "é" and "e\u{301}" where the library keeps two questions. Refuse such a set.
func checkSavedNames(_ inventory: [String]) throws {
  var names: [String: String] = [:]
  for name in inventory {
    if let previous = names[name], !previous.utf8.elementsEqual(name.utf8) {
      throw layerError("usage.argument")
    }
    names[name] = name
  }
}

/// The keys of a JSON object, or of its object member, exactly as written. Swift's JSON
/// decoders read keys into a String dictionary, which merges canonically equivalent names.
func exactKeys(_ json: Data, member: String? = nil) -> [String] {
  var scan = KeyScan(bytes: Array(json))
  return scan.keys(member: member) ?? []
}
private struct KeyScan {
  let bytes: [UInt8]
  var at = 0
  mutating func keys(member: String?) -> [String]? {
    guard let keys = objectKeys(stoppingAt: member) else { return nil }
    if member == nil { return keys }
    return at < bytes.count && bytes[at] == UInt8(ascii: "{") ? objectKeys(stoppingAt: nil) : []
  }
  mutating func space() {
    while at < bytes.count, [0x20, 0x09, 0x0A, 0x0D].contains(bytes[at]) { at += 1 }
  }
  /// The object's keys; with stoppingAt, stop at that key's value instead.
  mutating func objectKeys(stoppingAt member: String?) -> [String]? {
    space()
    guard at < bytes.count, bytes[at] == UInt8(ascii: "{") else { return nil }
    at += 1
    var keys: [String] = []
    while true {
      space()
      if at < bytes.count, bytes[at] == UInt8(ascii: "}") { return keys }
      guard let key = string() else { return nil }
      space()
      guard at < bytes.count, bytes[at] == UInt8(ascii: ":") else { return nil }
      at += 1
      space()
      if key == member { return keys }
      keys.append(key)
      guard skipValue() else { return nil }
      space()
      guard at < bytes.count else { return nil }
      if bytes[at] == UInt8(ascii: ",") { at += 1 } else { return keys }
    }
  }
  mutating func string() -> String? {
    guard at < bytes.count, bytes[at] == UInt8(ascii: "\"") else { return nil }
    let start = at
    at += 1
    while at < bytes.count, bytes[at] != UInt8(ascii: "\"") {
      at += bytes[at] == UInt8(ascii: "\\") ? 2 : 1
    }
    guard at < bytes.count else { return nil }
    at += 1
    return try? JSONDecoder().decode(String.self, from: Data(bytes[start..<at]))
  }
  /// Skip one value, stopping at the comma or brace after it.
  mutating func skipValue() -> Bool {
    var depth = 0
    while at < bytes.count {
      switch bytes[at] {
      case UInt8(ascii: "\""):
        guard string() != nil else { return false }
        continue
      case UInt8(ascii: "{"), UInt8(ascii: "["): depth += 1
      case UInt8(ascii: "}"), UInt8(ascii: "]"):
        if depth == 0 { return true }
        depth -= 1
      case UInt8(ascii: ","): if depth == 0 { return true }
      default: break
      }
      at += 1
    }
    return false
  }
}
