package dev.thinkthen.internal;

import java.lang.foreign.Arena;
import java.lang.foreign.MemorySegment;
import java.util.concurrent.CompletableFuture;
import java.util.concurrent.CompletionException;
import java.util.concurrent.ExecutionException;
import java.util.concurrent.Executor;
import java.util.concurrent.ForkJoinPool;
import java.util.concurrent.locks.ReentrantLock;

/**
 * One open general call. The thread that reads it drives it; any thread may cancel it; closing
 * cancels it, waits for a read in progress to return, then frees it. It starts no thread: an
 * async read borrows one from the executor it is given while it waits.
 */
public final class GeneralCall implements AutoCloseable {
    /** One step of a call: a result, a request for a record, or the end. */
    public sealed interface Step permits Result, NeedsInput, End {}
    /** One result, as the library's JSON. */
    public record Result(String json) implements Step {}
    /** The call has room for one record: send it or end the input. */
    public record NeedsInput() implements Step {}
    /** Every result has been read. */
    public record End() implements Step {}
    private static final NeedsInput NEEDS_INPUT = new NeedsInput();
    private static final End END = new End();

    private final @org.jspecify.annotations.Nullable GeneralClient owner;
    private final String language;
    private final MemorySegment call;
    private final ReentrantLock driving = new ReentrantLock();
    private final Object lifetime = new Object();
    private boolean freed;
    private volatile long settled;

    GeneralCall(@org.jspecify.annotations.Nullable GeneralClient owner, String language, MemorySegment call) {
        this.owner = owner;
        this.language = language;
        this.call = call;
    }

    /** Read the next step on this thread, which waits in the library until it comes. */
    public Step next() {
        driving.lock();
        try (var arena = Arena.ofConfined()) {
            live();
            var result = arena.allocate(Native.BUFFER);
            var error = arena.allocate(Native.BUFFER);
            int status = (int) Native.functions().next().invokeExact(call, result, error);
            settled = (long) Native.functions().settled().invokeExact(call);
            if (status == Native.OK) return new Result(Native.take(result));
            if (status == Native.END) return END;
            if (status == Native.NEEDS_INPUT) return NEEDS_INPUT;
            throw NativeError.of(Native.take(error));
        } catch (RuntimeException | Error error) { throw error; }
        catch (Throwable error) { throw new AssertionError(error); }
        finally { driving.unlock(); }
    }

    /**
     * Read the next step from a common-pool thread while this thread parks, so a virtual thread
     * leaves its carrier free and an interrupt cancels the call. The interrupt flag stays set.
     */
    public Step nextInterruptibly() {
        var pending = nextAsync(ForkJoinPool.commonPool());
        try { return pending.get(); }
        catch (InterruptedException interrupted) {
            cancel();
            Thread.currentThread().interrupt();
            try { return pending.join(); }
            catch (CompletionException failed) { throw unwrap(failed.getCause()); }
        } catch (ExecutionException failed) { throw unwrap(failed.getCause()); }
    }

    /** Read the next step on a thread borrowed from executor while it waits. */
    public CompletableFuture<Step> nextAsync(Executor executor) {
        return CompletableFuture.supplyAsync(() -> blocking(this::next), executor);
    }

    /** Run a wait that holds this thread, telling a fork-join pool so it can add a spare thread meanwhile. */
    public static <T> T blocking(java.util.function.Supplier<T> wait) {
        var block = new ForkJoinPool.ManagedBlocker() {
            private T value;
            private boolean done;
            @Override public boolean block() { value = wait.get(); done = true; return true; }
            @Override public boolean isReleasable() { return done; }
        };
        try { ForkJoinPool.managedBlock(block); }
        catch (InterruptedException interrupted) { Thread.currentThread().interrupt(); return wait.get(); }
        return block.value;
    }

    private static RuntimeException unwrap(Throwable failure) {
        if (failure instanceof RuntimeException runtime) return runtime;
        if (failure instanceof Error error) throw error;
        return new IllegalStateException(failure);
    }

    /** Send one record, as JSON, after next gave NeedsInput. Bytes that are not JSON fail in their own row. */
    public void send(byte[] record) {
        driving.lock();
        try (var arena = Arena.ofConfined()) {
            live();
            var error = arena.allocate(Native.BUFFER);
            int status = (int) Native.functions().send().invokeExact(call, Native.bytes(arena, record), (long) record.length, error);
            if (status != Native.OK) throw NativeError.of(Native.take(error));
        } catch (RuntimeException | Error error) { throw error; }
        catch (Throwable error) { throw new AssertionError(error); }
        finally { driving.unlock(); }
    }

    /** Say no more records are coming. */
    public void endInput() {
        driving.lock();
        try {
            live();
            Native.functions().endInput().invokeExact(call);
        } catch (RuntimeException | Error error) { throw error; }
        catch (Throwable error) { throw new AssertionError(error); }
        finally { driving.unlock(); }
    }

    /** Ask the call to stop. Any thread may, at any time; it returns at once. */
    public void cancel() {
        synchronized (lifetime) {
            if (freed) return;
            try { Native.functions().cancel().invokeExact(call); }
            catch (RuntimeException | Error error) { throw error; }
            catch (Throwable error) { throw new AssertionError(error); }
        }
    }

    /** How many records, from the first, the call had settled after the last step, whatever it gave. */
    public long settled() { return settled; }

    /**
     * Cancel and free the call. It waits for a read in progress to return; the free itself
     * returns at once, and the library ends the call's own thread.
     */
    @Override public void close() {
        cancel();
        boolean free;
        driving.lock();
        try {
            synchronized (lifetime) { free = !freed; freed = true; }
        } finally { driving.unlock(); }
        try {
            if (free) Native.functions().free().invokeExact(call);
        } catch (RuntimeException | Error error) { throw error; }
        catch (Throwable error) { throw new AssertionError(error); }
        finally {
            if (owner != null) owner.closed(this);
        }
    }

    private void live() {
        synchronized (lifetime) { if (freed) throw GeneralClient.layerError("local.cancelled", language); }
    }
}
