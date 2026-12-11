using System.Runtime.InteropServices;
using Microsoft.Win32.SafeHandles;

[assembly: System.Runtime.CompilerServices.DisableRuntimeMarshalling]
namespace ThinkThen;

// A client. Freeing it waits for the threads of calls freed while they still ran, such as an
// audit's, so a client collected without a dispose is freed on a pool thread, never on the
// finalizer thread.
internal sealed class ClientHandle : SafeHandleZeroOrMinusOneIsInvalid
{
    internal ClientHandle(nint value) : base(true) => SetHandle(value);
    // Set by the client's dispose, which frees on a thread that may wait.
    internal volatile bool Closing;
    protected override bool ReleaseHandle()
    {
        nint client = handle;
        if (Closing) Native.ClientFree(client);
        else _ = Waiting.Run(() => { Native.ClientFree(client); return 0; });
        return true;
    }
}

// A general call. The handle is released only once no thread is inside a native function with
// it, so a finalizer never frees a call another thread is reading. Freeing cancels the call and
// returns at once, so the finalizer thread may free it.
internal sealed class CallHandle : SafeHandleZeroOrMinusOneIsInvalid
{
    internal CallHandle(nint value) : base(true) => SetHandle(value);
    protected override bool ReleaseHandle() { Native.Free(handle); return true; }
}

// Bytes the library allocated: a pointer and a length, freed with thinkthen_buffer_free.
[StructLayout(LayoutKind.Sequential)]
internal struct Buffer { internal nint Data; internal nuint Length; }

internal static unsafe partial class Native
{
    private const string Library = "thinkthen_ffi";
    // The interface this layer was written against: major 6, minor 1.
    private const uint InterfaceVersion = 6u << 16 | 1u;
    internal const int Ok = 0, End = 1, NeedsInput = 2;
    private static readonly string[] Functions =
    [
        "thinkthen_abi_version", "thinkthen_abi_compatible", "thinkthen_general_client_open", "thinkthen_client_free",
        "thinkthen_general_open", "thinkthen_general_send", "thinkthen_general_end_input", "thinkthen_general_next",
        "thinkthen_general_settled", "thinkthen_general_cancel", "thinkthen_general_free", "thinkthen_general_error",
        "thinkthen_general_row_string", "thinkthen_buffer_free",
    ];
    private static readonly Lazy<nint> Loaded = new(Load);

    static Native() => NativeLibrary.SetDllImportResolver(typeof(Native).Assembly,
        (name, _, _) => name == Library ? Loaded.Value : nint.Zero);

    // Load the library before the first call, so a load failure is the caller's set-up error.
    internal static void Require() => _ = Loaded.Value;

    private static string PackagedPath()
    {
        string rid;
        string filename;
        if (OperatingSystem.IsLinux() && (RuntimeInformation.ProcessArchitecture is Architecture.X64 or Architecture.Arm64)
            && !RuntimeInformation.RuntimeIdentifier.Contains("musl", StringComparison.Ordinal))
        { rid = RuntimeInformation.ProcessArchitecture == Architecture.Arm64 ? "linux-arm64" : "linux-x64"; filename = "libthinkthen_ffi.so"; }
        else if (OperatingSystem.IsMacOS() && RuntimeInformation.ProcessArchitecture == Architecture.Arm64)
        { rid = "osx-arm64"; filename = "libthinkthen_ffi.dylib"; }
        else if (OperatingSystem.IsWindows() && RuntimeInformation.ProcessArchitecture == Architecture.X64)
        { rid = "win-x64"; filename = "thinkthen_ffi.dll"; }
        else throw new SetupException(new("local.io", "The ThinkThen package has no native asset for this runtime."));
        string root = AppContext.BaseDirectory;
        string path = Path.Combine(root, "runtimes", rid, "native", filename);
        return !File.Exists(path) && File.Exists(Path.Combine(root, filename)) ? Path.Combine(root, filename) : path;
    }

    // The library is not loaded yet, so these few messages are the layer's own.
    private static nint Load()
    {
        string? chosen = Environment.GetEnvironmentVariable("THINKTHEN_LIBRARY");
        if (!string.IsNullOrEmpty(chosen) && !Path.IsPathFullyQualified(chosen))
            throw new SetupException(new("local.io", "THINKTHEN_LIBRARY must be an absolute path"));
        string path = string.IsNullOrEmpty(chosen) ? PackagedPath() : chosen;
        nint library;
        try
        {
            library = NativeLibrary.Load(Path.GetFullPath(path), typeof(Native).Assembly,
                DllImportSearchPath.System32 | DllImportSearchPath.UseDllDirectoryForDependencies);
        }
        catch (Exception error) when (error is DllNotFoundException or BadImageFormatException)
        {
            throw new SetupException(new("local.io", $"cannot load native engine {path}: {error.Message}"), error);
        }
        try
        {
            var version = (delegate* unmanaged[Cdecl]<uint>)NativeLibrary.GetExport(library, "thinkthen_abi_version");
            var compatible = (delegate* unmanaged[Cdecl]<uint, uint, byte>)NativeLibrary.GetExport(library, "thinkthen_abi_compatible");
            if (compatible(InterfaceVersion, version()) == 0) throw new EntryPointNotFoundException();
            foreach (string function in Functions) NativeLibrary.GetExport(library, function);
            return library;
        }
        catch (EntryPointNotFoundException)
        {
            NativeLibrary.Free(library);
            // A library of another interface cannot be asked for its wording.
            throw new SetupException(new("usage.abi", "the native ABI is incompatible"));
        }
    }

    [LibraryImport(Library, EntryPoint = "thinkthen_general_client_open")]
    internal static partial int ClientOpen(byte* options, nuint length, out nint client, ref Buffer error);
    [LibraryImport(Library, EntryPoint = "thinkthen_client_free")]
    internal static partial void ClientFree(nint client);
    [LibraryImport(Library, EntryPoint = "thinkthen_general_open")]
    internal static partial int Open(ClientHandle client, byte* request, nuint length, out nint call, ref Buffer error);
    [LibraryImport(Library, EntryPoint = "thinkthen_general_open")]
    internal static partial int OpenWithoutClient(nint client, byte* request, nuint length, out nint call, ref Buffer error);
    [LibraryImport(Library, EntryPoint = "thinkthen_general_send")]
    internal static partial int Send(CallHandle call, byte* record, nuint length, ref Buffer error);
    [LibraryImport(Library, EntryPoint = "thinkthen_general_end_input")]
    internal static partial void EndInput(CallHandle call);
    [LibraryImport(Library, EntryPoint = "thinkthen_general_next")]
    internal static partial int Next(CallHandle call, ref Buffer result, ref Buffer error);
    [LibraryImport(Library, EntryPoint = "thinkthen_general_settled")]
    internal static partial ulong Settled(CallHandle call);
    [LibraryImport(Library, EntryPoint = "thinkthen_general_cancel")]
    internal static partial void Cancel(CallHandle call);
    [LibraryImport(Library, EntryPoint = "thinkthen_general_free")]
    internal static partial void Free(nint call);
    [LibraryImport(Library, EntryPoint = "thinkthen_general_error")]
    internal static partial int Error(byte* request, nuint length, ref Buffer error);
    [LibraryImport(Library, EntryPoint = "thinkthen_general_row_string")]
    internal static partial int RowString(byte* row, nuint length, ref Buffer text, ref Buffer error);
    [LibraryImport(Library, EntryPoint = "thinkthen_buffer_free")]
    internal static partial void BufferFree(ref Buffer buffer);

    // Copy the buffer's bytes, then free it.
    internal static byte[] Take(ref Buffer value)
    {
        try
        {
            byte[] bytes = new byte[checked((int)value.Length)];
            if (bytes.Length != 0) Marshal.Copy(value.Data, bytes, 0, bytes.Length);
            return bytes;
        }
        finally { BufferFree(ref value); }
    }
}
