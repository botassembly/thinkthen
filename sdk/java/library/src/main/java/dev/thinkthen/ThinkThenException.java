package dev.thinkthen;

/**
 * An unchecked call failure from the library: its stable code, such as {@code usage.closed}, the
 * library's message, and the backend's HTTP status when there is one. Each failure is one of five
 * subclasses, by class: {@link UsageException}, {@link SetupException}, {@link BackendException},
 * {@link CancelledException} and {@link InternalException}. A failed record is the sixth class,
 * {@link FailedException}.
 */
@SuppressWarnings("serial")
public abstract sealed class ThinkThenException extends RuntimeException
    permits UsageException, SetupException, BackendException, CancelledException, InternalException {
    private static final long serialVersionUID = 1L;
    /** The library's error. */
    private final RowError error;
    ThinkThenException(RowError error, @org.jspecify.annotations.Nullable Throwable cause) { super(error.message(),cause); this.error = error; }
    /**
     * Return the stable error code, such as {@code usage.closed}.
     * @return the code result
     */
    public String code() { return error.code(); }
    /**
     * Return the backend HTTP status when one exists.
     * @return the httpStatus result
     */
    public java.util.OptionalInt httpStatus() { return error.httpStatus(); }
}
