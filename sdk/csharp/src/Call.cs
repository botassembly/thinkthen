using System.Text.Json;

namespace ThinkThen;

// One result of a general call: a row's JSON, a request for the next record, or the end.
internal readonly record struct Step(int Status, byte[] Json);

// One open general call, with no thread of its own. A blocking read waits in the core on the
// caller's thread; an async read borrows a thread only while it waits. Cancel works from any
// thread and wakes a waiting read at once. Closing cancels, waits for the reader to leave, then
// frees.
internal sealed class GeneralCall : IDisposable, IAsyncDisposable
{
    private readonly CallHandle handle;
    private readonly CancellationToken supplied;
    private readonly CancellationTokenSource stop;
    private readonly CancellationTokenRegistration registration;
    // Held by the one thread inside a native read or send, and taken for good by a close.
    private readonly SemaphoreSlim driving = new(1, 1);
    private readonly object gate = new();
    private Task? closing;
    private bool closed;

    // The token that stops this call: the caller's, or the client's close.
    internal CancellationToken Token { get; }
    // How many records, from the first, the call had settled after the last read, whatever it gave.
    internal ulong Settled { get; private set; }

    private GeneralCall(nint pointer, CancellationToken supplied)
    {
        handle = new(pointer);
        this.supplied = supplied;
        stop = CancellationTokenSource.CreateLinkedTokenSource(supplied);
        Token = stop.Token;
        registration = Token.UnsafeRegister(static state => ((GeneralCall)state!).Cancel(), this);
    }

    internal static unsafe GeneralCall Open(ClientHandle? client, byte[] request, CancellationToken token)
    {
        Native.Require();
        var error = default(Buffer);
        int status;
        nint pointer;
        fixed (byte* data = request)
            status = client is null
                ? Native.OpenWithoutClient(0, data, (nuint)request.Length, out pointer, ref error)
                : Native.Open(client, data, (nuint)request.Length, out pointer, ref error);
        if (status != Native.Ok) throw Errors.From(Native.Take(ref error));
        Native.BufferFree(ref error);
        return new(pointer, token);
    }

    // Run a request that gives one result, such as usage or question, on this thread.
    internal static JsonElement Report(ClientHandle? client, byte[] request)
    {
        using var call = Open(client, request, default);
        Step step = call.Next();
        if (step.Status != Native.Ok) throw Errors.Abi();
        using var document = JsonDocument.Parse(step.Json);
        return document.RootElement.Clone();
    }

    internal OperationCanceledException Cancelled() => new(supplied.IsCancellationRequested ? supplied : Token);

    // Any thread, at any time; returns at once.
    internal void Cancel()
    {
        try { Native.Cancel(handle); }
        catch (ObjectDisposedException) { /* Already freed: nothing is left to stop. */ }
    }

    // Read the next result on this thread, waiting in the core as long as it takes.
    internal Step Next()
    {
        driving.Wait();
        try
        {
            if (closed) throw Cancelled();
            var result = default(Buffer);
            var error = default(Buffer);
            int status = Native.Next(handle, ref result, ref error);
            Settled = Native.Settled(handle);
            if (status == Native.Ok) { Native.BufferFree(ref error); return new(status, Native.Take(ref result)); }
            Native.BufferFree(ref result);
            if (status > 0) { Native.BufferFree(ref error); return new(status, []); }
            throw Errors.From(Native.Take(ref error), this);
        }
        finally { driving.Release(); }
    }

    // Read the next result on a pool thread, without holding the caller's thread while the core waits.
    internal Task<Step> NextAsync() => Waiting.Run(Next);

    internal unsafe void Send(byte[] record)
    {
        driving.Wait();
        try
        {
            if (closed) throw Cancelled();
            var error = default(Buffer);
            int status;
            fixed (byte* data = record) status = Native.Send(handle, data, (nuint)record.Length, ref error);
            if (status != Native.Ok) throw Errors.From(Native.Take(ref error), this);
            Native.BufferFree(ref error);
        }
        finally { driving.Release(); }
    }

    internal void EndInput()
    {
        driving.Wait();
        try
        {
            if (closed) throw Cancelled();
            Native.EndInput(handle);
        }
        finally { driving.Release(); }
    }

    public ValueTask DisposeAsync()
    {
        lock (gate) return new(closing ??= CloseAsync());
    }

    public void Dispose()
    {
        TaskCompletionSource? mine = null;
        Task task;
        lock (gate)
        {
            if (closing is null) { mine = new(TaskCreationOptions.RunContinuationsAsynchronously); closing = mine.Task; }
            task = closing;
        }
        if (mine is null) { task.GetAwaiter().GetResult(); return; }
        Stop();
        // Wait here, on the caller's thread only, for a reader to leave.
        driving.Wait();
        Free();
        // Let a later reader in, to find the call closed and throw rather than wait forever.
        driving.Release();
        mine.SetResult();
    }

    private async Task CloseAsync()
    {
        // Never run the caller's cancellation callbacks under the gate, nor on its context.
        await Task.CompletedTask.ConfigureAwait(ConfigureAwaitOptions.ForceYielding);
        Stop();
        await driving.WaitAsync().ConfigureAwait(false);
        Free();
        driving.Release();
    }

    private void Stop()
    {
        try { stop.Cancel(); }
        catch (AggregateException) { /* A caller's callback failed; the call still stops. */ }
        Cancel();
    }

    private void Free()
    {
        closed = true;
        registration.Dispose();
        handle.Dispose();
        stop.Dispose();
    }
}

// Where an async read waits. A thread of the standard pool that blocks in native code is not
// replaced quickly: the pool adds threads slowly when its threads stop finishing work, so 100
// reads blocking pool threads would hold up all other work for many seconds. So a read borrows a
// pool thread only while fewer than half the pool's minimum are blocked in reads; past that it
// waits on a thread made for that read alone (the long-running hint), which ends with the read.
// Most reads of a ready stream return at once and take the cheap pool path.
internal static class Waiting
{
    private static readonly int Budget = MinimumWorkers() / 2 is > 0 and var half ? half : 1;
    private static int MinimumWorkers() { ThreadPool.GetMinThreads(out int workers, out _); return workers; }
    private static int blocked;

    internal static Task<T> Run<T>(Func<T> read)
    {
        if (Interlocked.Increment(ref blocked) <= Budget)
            return Task.Run(() => { try { return read(); } finally { Interlocked.Decrement(ref blocked); } });
        Interlocked.Decrement(ref blocked);
        return Task.Factory.StartNew(read, CancellationToken.None, TaskCreationOptions.LongRunning, TaskScheduler.Default);
    }
}
