// swift-tools-version: 6.3
import Foundation
import PackageDescription

let root = URL(fileURLWithPath: #filePath).deletingLastPathComponent()
let sourceRoot =
  FileManager.default.fileExists(
    atPath: root.appendingPathComponent("sdk/swift/Package.swift").path) ? "sdk/swift/" : ""
// A packaged release holds the native library in Native; a checkout finds it through
// THINKTHEN_LIBRARY instead.
let packaged = FileManager.default.fileExists(
  atPath: root.appendingPathComponent(sourceRoot + "Sources/ThinkThen/Native").path)

let package = Package(
  name: "ThinkThen",
  platforms: [.macOS("15.0")],
  products: [.library(name: "ThinkThen", targets: ["ThinkThen"])],
  targets: [
    .target(
      name: "ThinkThen",
      path: sourceRoot + "Sources/ThinkThen",
      resources: packaged ? [.copy("Native")] : [],
      linkerSettings: [.linkedLibrary("dl", .when(platforms: [.linux]))])
  ],
  swiftLanguageModes: [.v6]
)
