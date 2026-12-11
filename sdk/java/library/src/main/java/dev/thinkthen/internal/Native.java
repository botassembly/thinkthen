package dev.thinkthen.internal;

import java.io.IOException;
import java.lang.foreign.AddressLayout;
import java.lang.foreign.Arena;
import java.lang.foreign.FunctionDescriptor;
import java.lang.foreign.Linker;
import java.lang.foreign.MemoryLayout;
import java.lang.foreign.MemorySegment;
import java.lang.foreign.StructLayout;
import java.lang.foreign.SymbolLookup;
import java.lang.foreign.ValueLayout;
import java.lang.invoke.MethodHandle;
import java.nio.charset.StandardCharsets;
import java.nio.file.InvalidPathException;
import java.nio.file.Path;
import java.util.Locale;

/** Finds and loads the library, and binds the general functions; nothing else in it. */
@SuppressWarnings("restricted")
final class Native {
    private Native() {}
    static final AddressLayout POINTER = ValueLayout.ADDRESS;
    static final ValueLayout.OfInt INT = ValueLayout.JAVA_INT;
    static final ValueLayout.OfLong SIZE = ValueLayout.JAVA_LONG;
    /** thinkthen_buffer: the library's bytes and their length. */
    static final StructLayout BUFFER = MemoryLayout.structLayout(POINTER.withName("data"), SIZE.withName("len"));
    static final int OK = 0;
    static final int END = 1;
    static final int NEEDS_INPUT = 2;

    /** The bound functions, once the library has loaded. */
    record Functions(MethodHandle clientOpen, MethodHandle clientFree, MethodHandle open, MethodHandle send,
                     MethodHandle endInput, MethodHandle next, MethodHandle settled, MethodHandle cancel, MethodHandle free,
                     MethodHandle error, MethodHandle rowString, MethodHandle bufferFree) {}

    private static volatile Functions functions;

    /** The general functions, loading the library on first use. */
    static Functions functions() {
        var loaded = functions;
        if (loaded != null) return loaded;
        synchronized (Native.class) {
            if (functions == null) functions = load();
            return functions;
        }
    }

    private static Path library() throws IOException {
        String chosen = System.getenv(Contract.LIBRARY_VARIABLE);
        if (chosen == null || chosen.isEmpty()) return packaged();
        try {
            var path = Path.of(chosen);
            if (path.isAbsolute()) return path;
        } catch (InvalidPathException error) {
            throw NativeError.loading(Contract.LIBRARY_PATH_MESSAGE, error);
        }
        throw NativeError.loading(Contract.LIBRARY_PATH_MESSAGE, null);
    }

    private static Path packaged() throws IOException {
        String os = System.getProperty("os.name").toLowerCase(Locale.ROOT);
        String arch = System.getProperty("os.arch");
        boolean arm = arch.equals("aarch64") || arch.equals("arm64");
        String platform = os.contains("linux") ? (arm ? "linux-aarch64" : "linux-amd64") : os.contains("mac") ? "macos-arm64" : os.contains("windows") ? "windows-amd64" : "unsupported";
        if (!(platform.equals("linux-amd64") && (arch.equals("amd64") || arch.equals("x86_64")))
                && !(platform.equals("windows-amd64") && (arch.equals("amd64") || arch.equals("x86_64")))
                && !(platform.equals("linux-aarch64") && arm)
                && !(platform.equals("macos-arm64") && arm)) {
            throw new IOException("No packaged ThinkThen native engine for " + os + " " + arch);
        }
        String file = platform.startsWith("linux") ? "libthinkthen_ffi.so" : platform.startsWith("windows") ? "thinkthen_ffi.dll" : "libthinkthen_ffi.dylib";
        return NativeAsset.resolve("/io/thinkthen/native/" + platform + "/" + file, file);
    }

    private static Functions load() {
        Path asset;
        try { asset = library(); }
        catch (IOException error) { throw NativeError.loading(error.getMessage(), error); }
        SymbolLookup symbols;
        try { symbols = SymbolLookup.libraryLookup(asset, Arena.global()); }
        catch (IllegalArgumentException error) { throw NativeError.loading("cannot load native engine " + asset + ": " + error.getMessage(), error); }
        var linker = Linker.nativeLinker();
        int actual;
        boolean compatible;
        try {
            actual = (int) bind(symbols, linker, "thinkthen_abi_version", FunctionDescriptor.of(INT)).invokeExact();
            compatible = (byte) bind(symbols, linker, "thinkthen_abi_compatible", FunctionDescriptor.of(ValueLayout.JAVA_BYTE, INT, INT))
                .invokeExact(Contract.ABI_VERSION, actual) != 0;
        } catch (RuntimeException | Error error) { throw error; }
        catch (Throwable error) { throw new AssertionError(error); }
        if (!compatible) throw NativeError.incompatible(Contract.ABI_CODE, Contract.ABI_MESSAGE);
        return new Functions(
            bind(symbols, linker, "thinkthen_general_client_open", FunctionDescriptor.of(INT, POINTER, SIZE, POINTER, POINTER)),
            bind(symbols, linker, "thinkthen_client_free", FunctionDescriptor.ofVoid(POINTER)),
            bind(symbols, linker, "thinkthen_general_open", FunctionDescriptor.of(INT, POINTER, POINTER, SIZE, POINTER, POINTER)),
            bind(symbols, linker, "thinkthen_general_send", FunctionDescriptor.of(INT, POINTER, POINTER, SIZE, POINTER)),
            bind(symbols, linker, "thinkthen_general_end_input", FunctionDescriptor.ofVoid(POINTER)),
            bind(symbols, linker, "thinkthen_general_next", FunctionDescriptor.of(INT, POINTER, POINTER, POINTER)),
            bind(symbols, linker, "thinkthen_general_settled", FunctionDescriptor.of(ValueLayout.JAVA_LONG, POINTER)),
            bind(symbols, linker, "thinkthen_general_cancel", FunctionDescriptor.ofVoid(POINTER)),
            bind(symbols, linker, "thinkthen_general_free", FunctionDescriptor.ofVoid(POINTER)),
            bind(symbols, linker, "thinkthen_general_error", FunctionDescriptor.of(INT, POINTER, SIZE, POINTER)),
            bind(symbols, linker, "thinkthen_general_row_string", FunctionDescriptor.of(INT, POINTER, SIZE, POINTER, POINTER)),
            bind(symbols, linker, "thinkthen_buffer_free", FunctionDescriptor.ofVoid(POINTER)));
    }

    private static MethodHandle bind(SymbolLookup symbols, Linker linker, String name, FunctionDescriptor descriptor) {
        var symbol = symbols.find(name).orElseThrow(() -> NativeError.incompatible(Contract.ABI_CODE, Contract.ABI_MESSAGE));
        return linker.downcallHandle(symbol, descriptor);
    }

    /** Copy bytes into native memory the arena owns. */
    static MemorySegment bytes(Arena arena, byte[] bytes) {
        return bytes.length == 0 ? arena.allocate(1) : arena.allocateFrom(ValueLayout.JAVA_BYTE, bytes);
    }

    /** The buffer's text; then free it. */
    static String take(MemorySegment buffer) {
        try {
            long length = buffer.get(SIZE, BUFFER.byteOffset(MemoryLayout.PathElement.groupElement("len")));
            if (length == 0) return "";
            var data = buffer.get(POINTER, BUFFER.byteOffset(MemoryLayout.PathElement.groupElement("data")));
            return new String(data.reinterpret(length).toArray(ValueLayout.JAVA_BYTE), StandardCharsets.UTF_8);
        } finally {
            try { functions().bufferFree().invokeExact(buffer); }
            catch (RuntimeException | Error error) { throw error; }
            catch (Throwable error) { throw new AssertionError(error); }
        }
    }

    /** The standard error a layer raises itself, worded by the library. */
    static NativeError layerError(String request) {
        try (var arena = Arena.ofConfined()) {
            byte[] bytes = request.getBytes(StandardCharsets.UTF_8);
            var error = arena.allocate(BUFFER);
            int status = (int) functions().error().invokeExact(bytes(arena, bytes), (long) bytes.length, error);
            if (status >= 0) throw new AssertionError("The library gave no error for " + request);
            return NativeError.of(take(error));
        } catch (RuntimeException | Error error) { throw error; }
        catch (Throwable error) { throw new AssertionError(error); }
    }
}
