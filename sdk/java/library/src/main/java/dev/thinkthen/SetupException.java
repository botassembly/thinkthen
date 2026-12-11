package dev.thinkthen;

/** A set-up problem: the key, the library or the local machine. */
@SuppressWarnings("serial")
public final class SetupException extends ThinkThenException {
    SetupException(RowError error, @org.jspecify.annotations.Nullable Throwable cause) { super(error,cause); }
}
