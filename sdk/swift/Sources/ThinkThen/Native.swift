import Foundation

#if os(Linux)
  import Glibc
#elseif os(Windows)
  import WinSDK
#else
  import Darwin
#endif

/// The shared interface this layer was built for: major 6, minor 1, the interface of this
/// release's core. The library says whether it serves it.
private let interfaceVersion: UInt32 = 6 << 16 | 1

/// The loaded library's general functions. Immutable once loaded and shared by every call.
final class Native: Sendable {
  static let loaded = Result { try Native() }
  private let clientOpen: NativeFunctions.ClientOpen
  private let open: NativeFunctions.Open
  private let sendRecord: NativeFunctions.Send
  private let nextResult: NativeFunctions.Next
  private let layerError: NativeFunctions.LayerError
  private let rowString: NativeFunctions.RowString
  private let bufferFree: NativeFunctions.BufferFree
  let settled: NativeFunctions.Settled
  let clientFree: NativeFunctions.Release
  let endInput: NativeFunctions.Release
  let cancel: NativeFunctions.Release
  let free: NativeFunctions.Release

  private init() throws {
    let chosen = ProcessInfo.processInfo.environment["THINKTHEN_LIBRARY"] ?? ""
    guard chosen.isEmpty || isFullPath(chosen) else {
      throw loadFailure("THINKTHEN_LIBRARY must be an absolute path")
    }
    // A chosen library serves any host; only the packaged one needs a known host.
    #if os(Linux) && arch(x86_64)
      let resource = "linux-x64/libthinkthen_ffi.so"
    #elseif os(Linux) && arch(arm64)
      let resource = "linux-arm64/libthinkthen_ffi.so"
    #elseif os(Windows) && arch(x86_64)
      let resource = "win-x64/thinkthen_ffi.dll"
    #elseif os(macOS) && arch(arm64)
      let resource = "osx-arm64/libthinkthen_ffi.dylib"
    #else
      guard !chosen.isEmpty else { throw loadFailure("No packaged engine for this host") }
      let resource = ""
    #endif
    let folders = [Bundle.main.bundleURL, Bundle.main.executableURL?.deletingLastPathComponent()]
    let bundles = folders.compactMap { $0 }.flatMap { base in
      ["ThinkThen_ThinkThen.bundle", "ThinkThen_ThinkThen.resources"].map {
        base.appendingPathComponent($0).appendingPathComponent("Native/" + resource).path
      }
    }
    let packaged = bundles.first(where: { FileManager.default.fileExists(atPath: $0) })
    guard let path = chosen.isEmpty ? packaged : chosen else {
      throw loadFailure(
        "cannot load native engine; searched \(bundles.joined(separator: ", ")); set THINKTHEN_LIBRARY to the native library path"
      )
    }
    #if os(Windows)
      // The search flags need a full path with backslashes, and they keep the
      // engine's dependencies out of the working folder.
      let file = URL(fileURLWithPath: path).withUnsafeFileSystemRepresentation {
        $0.map { String(cString: $0) } ?? path
      }
      let flags = DWORD(LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32)
      guard
        let handle = file.withCString(encodedAs: UTF16.self, { LoadLibraryExW($0, nil, flags) })
      else {
        throw loadFailure("cannot load native engine \(path): system error \(GetLastError())")
      }
    #else
      guard let handle = dlopen(path, RTLD_NOW | RTLD_LOCAL) else {
        throw loadFailure(
          "cannot load native engine \(path): "
            + (dlerror().map { String(cString: $0) } ?? "unknown loader error"))
      }
    #endif
    // A library refused below is unloaded again.
    var accepted = false
    defer {
      if !accepted {
        #if os(Windows)
          FreeLibrary(handle)
        #else
          dlclose(handle)
        #endif
      }
    }
    func symbol<T>(_ name: String, _: T.Type) throws -> T {
      #if os(Windows)
        let address = GetProcAddress(handle, name)
      #else
        let address = dlsym(handle, name)
      #endif
      guard let address else {
        throw interfaceRefused("the native library has no symbol \(name)")
      }
      return unsafeBitCast(address, to: T.self)
    }
    let found = try symbol("thinkthen_abi_version", NativeFunctions.Version.self)()
    let compatible = try symbol("thinkthen_abi_compatible", NativeFunctions.Compatible.self)
    // The header's THINKTHEN_ABI_ERROR_MESSAGE, since a library of another interface cannot word it.
    guard compatible(interfaceVersion, found) != 0 else {
      throw interfaceRefused("the native ABI is incompatible")
    }
    clientOpen = try symbol("thinkthen_general_client_open", NativeFunctions.ClientOpen.self)
    clientFree = try symbol("thinkthen_client_free", NativeFunctions.Release.self)
    open = try symbol("thinkthen_general_open", NativeFunctions.Open.self)
    sendRecord = try symbol("thinkthen_general_send", NativeFunctions.Send.self)
    endInput = try symbol("thinkthen_general_end_input", NativeFunctions.Release.self)
    nextResult = try symbol("thinkthen_general_next", NativeFunctions.Next.self)
    cancel = try symbol("thinkthen_general_cancel", NativeFunctions.Release.self)
    free = try symbol("thinkthen_general_free", NativeFunctions.Release.self)
    layerError = try symbol("thinkthen_general_error", NativeFunctions.LayerError.self)
    settled = try symbol("thinkthen_general_settled", NativeFunctions.Settled.self)
    rowString = try symbol("thinkthen_general_row_string", NativeFunctions.RowString.self)
    bufferFree = try symbol("thinkthen_buffer_free", NativeFunctions.BufferFree.self)
    accepted = true
  }

  /// Lend the library one empty buffer for the length of body.
  private func withBuffer<T>(_ body: (UnsafeMutableRawPointer) -> T) -> T {
    withUnsafeTemporaryAllocation(of: Int.self, capacity: NativeBuffer.words) { words in
      words.initialize(repeating: 0)
      return body(UnsafeMutableRawPointer(words.baseAddress!))
    }
  }
  /// Copy a buffer the library filled, then free it.
  private func take(_ buffer: UnsafeMutableRawPointer) -> Data {
    defer { bufferFree(buffer) }
    guard let data = NativeBuffer.data(buffer) else { return Data() }
    return Data(bytes: data, count: NativeBuffer.count(buffer))
  }
  private func failure(_ buffer: UnsafeMutableRawPointer) -> any Error {
    errorFromJSON(take(buffer))
  }
  private func withText<T>(_ bytes: Data, _ body: (UnsafePointer<CChar>?, Int) -> T) -> T {
    bytes.withUnsafeBytes { body($0.bindMemory(to: CChar.self).baseAddress, $0.count) }
  }

  func openClient(_ options: Data) throws -> OpaquePointer {
    var pointer: OpaquePointer?
    let error: (any Error)? = withBuffer { error in
      let status = withText(options) { clientOpen($0, $1, &pointer, error) }
      return status == 0 ? nil : failure(error)
    }
    if let error { throw error }
    guard let pointer else { throw internalFault("the library opened no client") }
    return pointer
  }
  func openCall(_ client: OpaquePointer?, _ request: Data) throws -> OpaquePointer {
    var pointer: OpaquePointer?
    let error: (any Error)? = withBuffer { error in
      let status = withText(request) { open(client, $0, $1, &pointer, error) }
      return status == 0 ? nil : failure(error)
    }
    if let error { throw error }
    guard let pointer else { throw internalFault("the library opened no call") }
    return pointer
  }
  func send(_ call: OpaquePointer, _ record: Data) throws {
    let error: (any Error)? = withBuffer { error in
      let status = withText(record) { sendRecord(call, $0, $1, error) }
      return status == 0 ? nil : failure(error)
    }
    if let error { throw error }
  }

  /// One step of a call: a result's JSON, a request for input, the end, or the error.
  enum Step: Sendable {
    case result(Data)
    case needsInput, end
    case failed(any Error)
  }
  /// Read the next step, waiting on this thread until the core has one.
  func next(_ call: OpaquePointer) -> Step {
    withBuffer { result in
      withBuffer { error in
        switch nextResult(call, result, error) {
        case 0: .result(take(result))
        case 1: .end
        case 2: .needsInput
        default: .failed(failure(error))
        }
      }
    }
  }

  /// The standard error for a code this layer raises itself, worded by the core.
  func error(
    _ code: String, function: FunctionName? = nil, site: String? = nil, name: String? = nil
  ) -> any Error {
    var request = ["code": code, "language": "swift"]
    if let function { request["function"] = function.rawValue }
    // A site names a case the library also refuses, so the library gives its own words.
    if let site { request["site"] = site }
    if let name { request["name"] = name }
    // A dictionary of strings always encodes.
    let bytes = (try? JSONEncoder().encode(request)) ?? Data()
    return withBuffer { error in
      _ = withText(bytes) { layerError($0, $1, error) }
      return failure(error)
    }
  }

  /// The core's text for a row, from its JSON.
  func text(_ row: Data) -> String {
    withBuffer { out in
      withBuffer { error in
        _ = withText(row) { rowString($0, $1, out, error) }
        bufferFree(error)
        return String(decoding: take(out), as: UTF8.self)
      }
    }
  }

  /// Run an operation that gives one result, here on this thread, and return that result.
  func report(_ client: OpaquePointer?, _ request: Data) throws -> Data {
    let call = try openCall(client, request)
    defer { free(call) }
    switch next(call) {
    case .result(let result): return result
    case .failed(let error): throw error
    case .needsInput, .end: throw internalFault("an operation that reports gave no result")
    }
  }
}

/// The standard error for a code this layer raises itself, or the reason the library did not load.
func layerError(
  _ code: String, function: FunctionName? = nil, site: String? = nil, name: String? = nil
) -> any Error {
  switch Native.loaded {
  case .success(let native): native.error(code, function: function, site: site, name: name)
  case .failure(let error): error
  }
}

/// True for a path the system loader opens without searching.
private func isFullPath(_ path: String) -> Bool {
  #if os(Windows)
    let bytes = Array(path.utf8)
    let separators = [UInt8(ascii: "\\"), UInt8(ascii: "/")]
    return path.hasPrefix("\\\\")
      || (bytes.count > 2 && bytes[1] == UInt8(ascii: ":") && separators.contains(bytes[2]))
  #else
    return path.hasPrefix("/")
  #endif
}

// The core is not loaded, or is another interface's, so these two errors are worded here.
private func loadFailure(_ message: String) -> SetupError {
  SetupError(code: "local.io", message: message)
}
private func interfaceRefused(_ message: String) -> SetupError {
  SetupError(code: "usage.abi", message: message)
}
