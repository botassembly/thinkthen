// The general functions' types, written by hand because the package loads the library at run
// time. Swift's check type-checks each against the shared header (tests/probes/HeaderTypes.swift).

/// A thinkthen_buffer: the library's bytes, as a pointer and then a length, each one word.
/// Functions take it as a raw pointer, since a Swift struct has no C layout.
enum NativeBuffer {
  static let words = 2
  static func data(_ buffer: UnsafeMutableRawPointer) -> UnsafeRawPointer? {
    buffer.load(as: UnsafeRawPointer?.self)
  }
  static func count(_ buffer: UnsafeMutableRawPointer) -> Int {
    buffer.load(fromByteOffset: MemoryLayout<UnsafeRawPointer?>.stride, as: Int.self)
  }
}

enum NativeFunctions {
  /// thinkthen_abi_version
  typealias Version = @convention(c) () -> UInt32
  /// thinkthen_abi_compatible
  typealias Compatible = @convention(c) (UInt32, UInt32) -> UInt8
  /// thinkthen_general_client_open
  typealias ClientOpen =
    @convention(c) (
      UnsafePointer<CChar>?, Int, UnsafeMutablePointer<OpaquePointer?>?,
      UnsafeMutableRawPointer?
    ) -> Int32
  /// thinkthen_general_open
  typealias Open =
    @convention(c) (
      OpaquePointer?, UnsafePointer<CChar>?, Int, UnsafeMutablePointer<OpaquePointer?>?,
      UnsafeMutableRawPointer?
    ) -> Int32
  /// thinkthen_general_send
  typealias Send =
    @convention(c) (OpaquePointer?, UnsafePointer<CChar>?, Int, UnsafeMutableRawPointer?)
    -> Int32
  /// thinkthen_general_next
  typealias Next =
    @convention(c) (
      OpaquePointer?, UnsafeMutableRawPointer?, UnsafeMutableRawPointer?
    ) -> Int32
  /// thinkthen_general_error
  typealias LayerError =
    @convention(c) (UnsafePointer<CChar>?, Int, UnsafeMutableRawPointer?) -> Int32
  /// thinkthen_general_row_string
  typealias RowString =
    @convention(c) (
      UnsafePointer<CChar>?, Int, UnsafeMutableRawPointer?, UnsafeMutableRawPointer?
    ) -> Int32
  /// thinkthen_general_settled
  typealias Settled = @convention(c) (OpaquePointer?) -> UInt64
  /// thinkthen_client_free, thinkthen_general_end_input, thinkthen_general_cancel and
  /// thinkthen_general_free
  typealias Release = @convention(c) (OpaquePointer?) -> Void
  /// thinkthen_buffer_free
  typealias BufferFree = @convention(c) (UnsafeMutableRawPointer?) -> Void
}
