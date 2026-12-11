// Type-checked, never run, beside Sources/ThinkThen/NativeFunctions.swift and a module map for
// the shared header: each hand-written function type must take what the header declares.
import CThinkThen

private func buffer(_ raw: UnsafeMutableRawPointer?) -> UnsafeMutablePointer<thinkthen_buffer>? {
  raw?.assumingMemoryBound(to: thinkthen_buffer.self)
}
// Locals, as a global closure is not Sendable in Swift 6.
func headerTypes() {
  // thinkthen_buffer is a pointer and then a length, as NativeBuffer reads it.
  let layout: (UnsafeMutablePointer<UInt8>?, Int) -> thinkthen_buffer =
    thinkthen_buffer.init(data:len:)
  let version: NativeFunctions.Version = { thinkthen_abi_version() }
  let compatible: NativeFunctions.Compatible = { thinkthen_abi_compatible($0, $1) }
  let clientOpen: NativeFunctions.ClientOpen = {
    thinkthen_general_client_open($0, $1, $2, buffer($3))
  }
  let clientFree: NativeFunctions.Release = { thinkthen_client_free($0) }
  let open: NativeFunctions.Open = { thinkthen_general_open($0, $1, $2, $3, buffer($4)) }
  let send: NativeFunctions.Send = { thinkthen_general_send($0, $1, $2, buffer($3)) }
  let endInput: NativeFunctions.Release = { thinkthen_general_end_input($0) }
  let next: NativeFunctions.Next = { thinkthen_general_next($0, buffer($1), buffer($2)) }
  let cancel: NativeFunctions.Release = { thinkthen_general_cancel($0) }
  let free: NativeFunctions.Release = { thinkthen_general_free($0) }
  let layerError: NativeFunctions.LayerError = {
    thinkthen_general_error($0, $1, buffer($2))
  }
  let rowString: NativeFunctions.RowString = {
    thinkthen_general_row_string($0, $1, buffer($2), buffer($3))
  }
  let settled: NativeFunctions.Settled = { thinkthen_general_settled($0) }
  let bufferFree: NativeFunctions.BufferFree = { thinkthen_buffer_free(buffer($0)) }
  _ = (
    layout, version, compatible, clientOpen, clientFree, open, send, endInput, next, cancel, free,
    layerError, rowString, settled, bufferFree
  )
}
