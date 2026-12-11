package dev.thinkthen;

/** The caller's mistake: fix the question, the arguments or the input. */
@SuppressWarnings("serial")
public final class UsageException extends ThinkThenException {
    UsageException(RowError error, @org.jspecify.annotations.Nullable Throwable cause) { super(error,cause); }
}
