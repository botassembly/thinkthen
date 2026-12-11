package dev.thinkthen;

/** A backend that failed, refused or answered badly. */
@SuppressWarnings("serial")
public final class BackendException extends ThinkThenException {
    BackendException(RowError error, @org.jspecify.annotations.Nullable Throwable cause) { super(error,cause); }
}
