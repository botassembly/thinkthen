import Foundation

extension Client {
  func evaluate<Q: SavedQuestion & FunctionShape, T: Encodable & Sendable>(
    _ question: Q, input: any RecordSource, item: T.Type, name: String?
  ) -> Rows<Row<Q, T>> {
    rows(question, source: input, name: name) { row, retained in
      try decodeRow(Q.self, row, item: retained, as: T.self)
    }
  }
}

/// Turn one row the library wrote into Swift's row, with the caller's record it answers.
func decodeRow<F: FunctionShape, T: Sendable>(
  _ type: F.Type, _ row: JSONValue, item retained: (any Sendable)?, as: T.Type,
  questions: JSONValue = .null
) throws -> Row<F, T> {
  guard let item = retained as? T else {
    throw internalFault("a row came back for a record that was not sent")
  }
  let decoder = JSONDecoder()
  decoder.userInfo[.originalItem] = item
  decoder.userInfo[.parentRow] = row
  decoder.userInfo[.questionDefinitions] = questions.object["questions"] ?? .null
  return try Row(saved: row, item: item, decoder: decoder)
}
extension CodingUserInfoKey {
  static let originalItem = Self(rawValue: "ThinkThen.originalItem")!
  static let parentRow = Self(rawValue: "ThinkThen.parentRow")!
  static let questionDefinitions = Self(rawValue: "ThinkThen.questionDefinitions")!
}
