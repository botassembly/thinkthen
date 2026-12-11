package dev.thinkthen;

/** A fault in ThinkThen. */
@SuppressWarnings("serial")
public final class InternalException extends ThinkThenException {
    InternalException(RowError error, @org.jspecify.annotations.Nullable Throwable cause) { super(error,cause); }
}
