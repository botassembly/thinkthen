import Foundation

// Positions count Unicode scalars from zero, with an exclusive end, as a saved row writes them:
// `text.unicodeScalars` indexed by `start` and `end` is the span.
public struct TextSpan: Sendable, Codable, Equatable, Hashable {
  public let text: String
  public let start: Int
  public let end: Int
}
public struct RecognizedName: Sendable, Codable, Equatable, Hashable {
  public let text: String
  public let start: Int
  public let end: Int
  public let kind: String
  public let probability: Double
}
public struct RelationName: Sendable, Codable, Equatable, Hashable {
  public let text: String
  public let start: Int
  public let end: Int
  public let kind: String
}
public struct KindDetail: Sendable, Codable, Equatable, Hashable {
  public let text: String
  public let start: Int
  public let end: Int
  public let kinds: [String: Double]
}
public struct PieceDetail: Sendable, Codable, Equatable, Hashable {
  public let text: String
  public let start: Int
  public let end: Int
  public let tags: [BoundaryTag: Double]
}
public struct Relation: Sendable, Codable, Equatable, Hashable {
  public let source: RelationName
  public let target: RelationName
  public let relation: String
  public let probability: Double
  public let either: Bool
  enum CodingKeys: String, CodingKey { case source, target, relation, probability, either }
  public init(from decoder: any Decoder) throws {
    let c = try decoder.container(keyedBy: CodingKeys.self)
    source = try c.decode(RelationName.self, forKey: .source)
    target = try c.decode(RelationName.self, forKey: .target)
    relation = try c.decode(String.self, forKey: .relation)
    probability = try c.decode(Double.self, forKey: .probability)
    either = try c.decodeIfPresent(Bool.self, forKey: .either) ?? false
  }
  public func encode(to encoder: any Encoder) throws {
    var c = encoder.container(keyedBy: CodingKeys.self)
    try c.encode(source, forKey: .source)
    try c.encode(target, forKey: .target)
    try c.encode(relation, forKey: .relation)
    try c.encode(probability, forKey: .probability)
    if either { try c.encode(either, forKey: .either) }
  }
}
public struct LabelDetail: Sendable, Codable, Equatable, Hashable {
  public let labels: [String: Double]
}
public struct LevelDetail: Sendable, Codable, Equatable, Hashable { public let levels: [Double] }
public struct RelationDetail: Sendable, Codable, Equatable, Hashable {
  public let names: [RecognizedName]
  public let pairs: [Relation]
}
public struct RecognizeDetail: Sendable, Codable, Equatable, Hashable {
  public let pieces: [PieceDetail]
  public let names: [KindDetail]
}
/// A key of a piece's tags, so the tags read and save as a JSON object.
public enum BoundaryTag: String, Sendable, Codable, CodingKeyRepresentable {
  case begin = "BEGIN"
  case inside = "INSIDE"
  case end = "END"
  case single = "SINGLE"
  case out = "OUT"
}
