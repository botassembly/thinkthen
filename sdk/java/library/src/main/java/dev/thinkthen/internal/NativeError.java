package dev.thinkthen.internal;

import com.fasterxml.jackson.databind.JsonNode;
import com.fasterxml.jackson.databind.ObjectMapper;
import java.io.IOException;
import java.util.ArrayList;
import java.util.List;

/**
 * An error as the library writes it: its code, class, message, HTTP status, and for a kept-only
 * filter the failed rows. The Java and Kotlin layers turn it into their own exception types.
 */
public final class NativeError extends RuntimeException {
    private static final long serialVersionUID = 1L;
    private static final ObjectMapper JSON = new ObjectMapper();
    private final String code;
    private final String errorClass;
    private final @org.jspecify.annotations.Nullable Integer httpStatus;
    private final transient List<String> failed;

    private NativeError(String code, String errorClass, String message, @org.jspecify.annotations.Nullable Integer httpStatus, List<String> failed, @org.jspecify.annotations.Nullable Throwable cause) {
        super(message, cause);
        this.code = code;
        this.errorClass = errorClass;
        this.httpStatus = httpStatus;
        this.failed = List.copyOf(failed);
    }

    /** Read the library's error JSON. */
    static NativeError of(String json) {
        JsonNode value;
        try { value = JSON.readTree(json); }
        catch (IOException error) { throw new AssertionError("The library wrote an error that is not JSON", error); }
        var failed = new ArrayList<String>();
        value.path("failed").forEach(row -> failed.add(row.toString()));
        return new NativeError(value.path("code").asText(), value.path("class").asText(), value.path("message").asText(),
            value.hasNonNull("http_status") ? value.get("http_status").intValue() : null, failed, null);
    }

    /** The library did not load, so it cannot word the error. */
    static NativeError loading(String message, @org.jspecify.annotations.Nullable Throwable cause) {
        return new NativeError("local.io", "setup", message, null, List.of(), cause);
    }

    /** The library loaded but serves another interface version. */
    static NativeError incompatible(String code, String message) {
        return new NativeError(code, "setup", message, null, List.of(), null);
    }

    /** The stable code, such as usage.closed. */
    public String code() { return code; }
    /** One of usage, setup, backend, record, cancelled and internal. */
    public String errorClass() { return errorClass; }
    /** The backend's HTTP status when there is one. */
    public @org.jspecify.annotations.Nullable Integer httpStatus() { return httpStatus; }
    /** A kept-only filter's failed rows, as JSON, in input order. */
    public List<String> failed() { return failed; }
}
