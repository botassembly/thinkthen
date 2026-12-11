package dev.thinkthen;

/** A call that was cancelled. It is the cause of the {@link java.util.concurrent.CancellationException} a stopped call throws. */
@SuppressWarnings("serial")
public final class CancelledException extends ThinkThenException {
    CancelledException(RowError error, @org.jspecify.annotations.Nullable Throwable cause) { super(error,cause); }
}
