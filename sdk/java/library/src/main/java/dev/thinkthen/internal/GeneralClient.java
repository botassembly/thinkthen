package dev.thinkthen.internal;

import com.fasterxml.jackson.databind.ObjectMapper;
import com.fasterxml.jackson.databind.node.ObjectNode;
import java.lang.foreign.Arena;
import java.lang.foreign.MemorySegment;
import java.nio.charset.StandardCharsets;
import java.util.HashSet;
import java.util.Set;

/**
 * A client for the general call: open calls from request JSON and read their results. Closing it
 * closes every call still open, keeps the client's last usage, and frees it.
 */
public final class GeneralClient implements AutoCloseable {
    private static final ObjectMapper JSON = new ObjectMapper();
    private final String language;
    private final Set<GeneralCall> calls = new HashSet<>();
    private MemorySegment handle;
    private boolean closed;
    private @org.jspecify.annotations.Nullable String finalUsage;

    /**
     * Open a client. language is "java" or "kotlin", so hints name that language's functions;
     * settings is the settings object as JSON, passed as the caller gave it.
     */
    public GeneralClient(String language, String settings) {
        this.language = language;
        ObjectNode options = JSON.createObjectNode();
        options.put("language", language);
        options.put("offsets", "utf16");
        try { options.set("settings", JSON.readTree(settings)); }
        catch (java.io.IOException error) { throw layerError("usage.settings", language); }
        byte[] bytes = options.toString().getBytes(StandardCharsets.UTF_8);
        try (var arena = Arena.ofConfined()) {
            var out = arena.allocate(Native.POINTER);
            var error = arena.allocate(Native.BUFFER);
            int status;
            try { status = (int) Native.functions().clientOpen().invokeExact(Native.bytes(arena, bytes), (long) bytes.length, out, error); }
            catch (RuntimeException | Error failure) { throw failure; }
            catch (Throwable failure) { throw new AssertionError(failure); }
            finally { java.util.Arrays.fill(bytes, (byte) 0); }
            if (status != Native.OK) throw NativeError.of(Native.take(error));
            handle = out.get(Native.POINTER, 0);
        }
    }

    /** Open a call from request JSON. */
    public synchronized GeneralCall open(byte[] request) {
        if (closed) throw layerError("usage.closed", language);
        var call = open(handle, request, language, this);
        calls.add(call);
        return call;
    }

    /** Run an operation that gives one result, such as toolbox, with no client, and return that result. */
    public static String report(byte[] request, String language) {
        try (var call = open(MemorySegment.NULL, request, language, null)) { return single(call); }
    }

    /** Run an operation that gives one result on this client. */
    public String reportHere(byte[] request) {
        try (var call = open(request)) { return single(call); }
    }

    private static String single(GeneralCall call) {
        if (call.nextInterruptibly() instanceof GeneralCall.Result result) return result.json();
        throw new IllegalStateException("the library gave no result for a one-result operation");
    }

    private static GeneralCall open(MemorySegment client, byte[] request, String language, @org.jspecify.annotations.Nullable GeneralClient owner) {
        try (var arena = Arena.ofConfined()) {
            var out = arena.allocate(Native.POINTER);
            var error = arena.allocate(Native.BUFFER);
            int status = (int) Native.functions().open().invokeExact(client, Native.bytes(arena, request), (long) request.length, out, error);
            if (status != Native.OK) throw NativeError.of(Native.take(error));
            return new GeneralCall(owner, language, out.get(Native.POINTER, 0));
        } catch (RuntimeException | Error error) { throw error; }
        catch (Throwable error) { throw new AssertionError(error); }
    }

    synchronized void closed(GeneralCall call) { calls.remove(call); }

    /** The client's usage as JSON; after close, its usage when it closed. */
    public String usage() {
        synchronized (this) {
            // A close in progress keeps the usage once its calls stop; wait for it. The wait is
            // short, so an interrupt is kept for the caller rather than cutting it off.
            boolean interrupted = false;
            while (closed && handle.address() != 0) {
                try { wait(); } catch (InterruptedException interruption) { interrupted = true; }
            }
            if (interrupted) Thread.currentThread().interrupt();
            if (closed) {
                if (finalUsage == null) throw layerError("usage.closed", language);
                return finalUsage;
            }
        }
        return reportHere("{\"operation\":\"usage\"}".getBytes(StandardCharsets.UTF_8));
    }

    /** The standard error the layer raises itself, worded by the library, with a function's name when it has one. */
    public static NativeError layerError(String code, String language, @org.jspecify.annotations.Nullable String function) {
        ObjectNode request = JSON.createObjectNode();
        request.put("code", code);
        request.put("language", language);
        if (function != null) request.put("function", function);
        return Native.layerError(request.toString());
    }

    static NativeError layerError(String code, String language) { return layerError(code, language, null); }

    /** The library's own error for a case it also refuses, at a site describe lists, with the form entry's name for a form site. */
    public static NativeError siteError(String code, String language, String site, @org.jspecify.annotations.Nullable String name) {
        ObjectNode request = JSON.createObjectNode();
        request.put("code", code);
        request.put("language", language);
        request.put("site", site);
        if (name != null) request.put("name", name);
        return Native.layerError(request.toString());
    }

    /** A result row's text, from its JSON, as the library prints it for every language. */
    public static String rowText(String row) {
        byte[] bytes = row.getBytes(StandardCharsets.UTF_8);
        try (var arena = Arena.ofConfined()) {
            var out = arena.allocate(Native.BUFFER);
            var error = arena.allocate(Native.BUFFER);
            if ((int) Native.functions().rowString().invokeExact(Native.bytes(arena, bytes), (long) bytes.length, out, error) != Native.OK) throw NativeError.of(Native.take(error));
            return Native.take(out);
        } catch (RuntimeException | Error error) { throw error; }
        catch (Throwable error) { throw new AssertionError(error); }
    }

    /** The same error for this client's language. */
    public NativeError layerError(String code) { return layerError(code, language, null); }

    /** Close every open call, keep the final usage, and free the client. Closing twice does nothing. */
    @Override public void close() {
        Set<GeneralCall> open;
        synchronized (this) {
            if (closed) return;
            closed = true;
            open = Set.copyOf(calls);
        }
        for (var call : open) call.close();
        synchronized (this) {
            try (var settled = open(handle, "{\"operation\":\"usage\",\"settled\":true}".getBytes(StandardCharsets.UTF_8), language, null)) { finalUsage = single(settled); }
            catch (RuntimeException error) { finalUsage = null; }
            finally {
                try { Native.functions().clientFree().invokeExact(handle); }
                catch (RuntimeException | Error error) { throw error; }
                catch (Throwable error) { throw new AssertionError(error); }
                finally {
                    handle = MemorySegment.NULL;
                    notifyAll();
                }
            }
        }
    }
}
