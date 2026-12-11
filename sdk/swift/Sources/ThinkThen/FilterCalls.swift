import Foundation

extension Client {
  public func filter<S: Sequence & Sendable>(
    _ question: FilterQuestion, records: S, name: String? = nil
  ) -> Rows<S.Element> where S.Element: Encodable & Sendable {
    keptRecords(self, question, source(records), name: name)
  }
  public func filter<S: AsyncSequence & Sendable>(
    _ question: FilterQuestion, records: S, name: String? = nil
  ) -> Rows<S.Element> where S.Element: Encodable & Sendable {
    keptRecords(self, question, source(records), name: name)
  }
  public func filter<S: Sequence & Sendable>(
    _ question: String, records: S, yesMeans: String? = nil, noMeans: String? = nil,
    threshold: Double? = nil, field: String? = nil, name: String? = nil
  ) -> Rows<S.Element> where S.Element: Encodable & Sendable {
    filter(
      FilterQuestion(
        question, yesMeans: yesMeans, noMeans: noMeans, threshold: threshold, field: field),
      records: records, name: name)
  }
  public func filter<S: AsyncSequence & Sendable>(
    _ question: String, records: S, yesMeans: String? = nil, noMeans: String? = nil,
    threshold: Double? = nil, field: String? = nil, name: String? = nil
  ) -> Rows<S.Element> where S.Element: Encodable & Sendable {
    filter(
      FilterQuestion(
        question, yesMeans: yesMeans, noMeans: noMeans, threshold: threshold, field: field),
      records: records, name: name)
  }
}

// The library gives a filter's kept rows, then one error naming any failed records.
private func keptRecords<T: Encodable & Sendable>(
  _ client: Client, _ question: FilterQuestion, _ input: any RecordSource, name: String?
) -> Rows<T> {
  client.rows(question, source: input, name: name, filter: true) { _, retained in
    guard let item = retained as? T else {
      throw internalFault("a row came back for a record that was not sent")
    }
    return item
  }
}
