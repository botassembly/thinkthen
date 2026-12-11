import Foundation

/// A form's entries. Each selector returns an ordinary typed result.
public struct Annotations<Item: Sendable>: Sendable, Codable, Equatable, Hashable {
  private let entries: [String: JSONValue]
  private let definitions: [String: JSONValue]
  private let entryRows: [String: JSONValue]
  private let item: Item
  public init(from decoder: any Decoder) throws {
    entries = try decoder.singleValueContainer().decode([String: JSONValue].self)
    guard let original = decoder.userInfo[.originalItem] as? Item,
      let parent = decoder.userInfo[.parentRow] as? JSONValue
    else {
      throw internalFault("an annotate row was read without its record")
    }
    item = original
    // Ordinary entries expose inherited position/id/source as their own fields.
    // Freeze that same expanded representation for lookup, equality and hashing.
    entryRows = entries.mapValues { expandedEntry($0, parent: parent) }
    definitions = (decoder.userInfo[.questionDefinitions] as? JSONValue)?.object ?? [:]
  }
  /// The named entry's row, refused in the library's words when the form has no such entry or
  /// it asks another function.
  private func entry<F: FunctionShape>(_ name: String, type: F.Type) throws -> JSONValue {
    guard let entry = exactValue(entryRows, name) else {
      throw layerError("usage.name", site: "form_name", name: name)
    }
    guard entry.object["function"]?.string == F.function.rawValue else {
      throw layerError("usage.function", site: "form_function", name: name)
    }
    return entry
  }
  /// The named entry's question, as the form asked it.
  private func definition<F: FunctionShape>(_ name: String, type: F.Type) throws -> JSONValue {
    _ = try entry(name, type: type)
    guard let definition = exactValue(definitions, name) else {
      throw internalFault("a form entry was read without its question")
    }
    return definition
  }
  private func select<F: FunctionShape>(_ name: String, type: F.Type) throws -> Row<F, Item> {
    let entry = try entry(name, type: type)
    let decoder = JSONDecoder()
    decoder.userInfo[.originalItem] = item
    decoder.userInfo[.parentRow] = entry
    return try Row(saved: entry, item: item, decoder: decoder)
  }
  public func decide(_ name: String) throws -> DecideRow<Item> {
    try select(name, type: DecideQuestion.self)
  }
  public func find(_ name: String) throws -> FindRow<Item> {
    try select(name, type: FindQuestion.self)
  }
  public func recognize(_ name: String) throws -> RecognizeRow<Item> {
    try select(name, type: RecognizeQuestion.self)
  }
  public func relate(_ name: String) throws -> RelateRow<Item> {
    try select(name, type: RelateQuestion.self)
  }
  public func score(_ name: String) throws -> ScoreRow<Item> {
    try select(name, type: ScoreQuestion.self)
  }
  public func choose(_ name: String) throws -> ChooseRow<String, Item> {
    try select(name, type: ChooseQuestion<String>.self)
  }
  public func choose<E: RawRepresentable & CaseIterable & Hashable & Sendable>(
    _ name: String, choices: E.Type
  ) throws -> ChooseRow<E, Item> where E.RawValue == String {
    try checkDomain(
      try definition(name, type: ChooseQuestion<E>.self), key: "choices", type: E.self)
    return try select(name, type: ChooseQuestion<E>.self)
  }
  public func tag(_ name: String) throws -> TagRow<String, Item> {
    try select(name, type: TagQuestion<String>.self)
  }
  public func tag<E: RawRepresentable & CaseIterable & Hashable & Sendable>(
    _ name: String, labels: E.Type
  ) throws -> TagRow<E, Item> where E.RawValue == String {
    try checkDomain(try definition(name, type: TagQuestion<E>.self), key: "labels", type: E.self)
    return try select(name, type: TagQuestion<E>.self)
  }
  public func encode(to encoder: any Encoder) throws { try entries.encode(to: encoder) }
  public static func == (lhs: Self, rhs: Self) -> Bool { lhs.entryRows == rhs.entryRows }
  public func hash(into hasher: inout Hasher) { hasher.combine(entryRows) }
}
