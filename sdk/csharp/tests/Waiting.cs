using System.Diagnostics;
using ThinkThen;

// Waiting and cancelling in C#'s style, measured as the Java ticket measured them: threads
// with 100 open streams and with 100 async reads waiting on a held backend, rows per second
// on the stub backend, and other work that keeps running while reads wait and calls close.
internal static partial class Program
{
    private const int StreamCount = 100;
    private const int RowCount = 20_000;

    private static void Report(string name, object value) => Console.WriteLine($"WAITING {name}: {value}");

    private static int OsThreads()
    {
        using var process = Process.GetCurrentProcess();
        return process.Threads.Count;
    }

    // How long a new item on the standard pool waits before it runs.
    private static async Task<long> PoolDelay()
    {
        var clock = Stopwatch.StartNew();
        await Task.Run(() => { });
        return clock.ElapsedMilliseconds;
    }

    private static async Task WaitingCases(string loopback)
    {
        Report("cores", Environment.ProcessorCount);
        var failures = new List<Exception>();
        foreach (Func<Task> group in new Func<Task>[] { RowsPerSecond, OpenStreams, () => HeldReads(loopback), () => OtherWorkWhileClosing(loopback),
            () => HeldBatches(loopback), () => ErrorClasses(loopback), BusyAuditClose })
        {
            try { await group(); }
            catch (Exception error) { failures.Add(error); Console.Error.WriteLine("FAIL C# waiting: " + error.Message); }
        }
        if (failures.Count != 0) throw new AggregateException(failures);
        Console.WriteLine("C# waiting cases passed.");
    }

    private static async Task RowsPerSecond()
    {
        await using var client = new ThinkThenClient(new() { Backend = Backend.Stub });
        string[] records = Enumerable.Repeat("alpha", RowCount).ToArray();
        double best = 0;
        for (int round = 0; round < 3; round++)
        {
            var clock = Stopwatch.StartNew();
            int count = 0;
            await foreach (var row in client.DecideStreamAsync("Ready?", records)) { Check(row.IsAnswered, "stub row not answered"); count++; }
            Check(count == RowCount, "stream lost rows");
            best = Math.Max(best, RowCount / clock.Elapsed.TotalSeconds);
        }
        Report($"rows per second, DecideStreamAsync over an array (stub, best of 3, {RowCount} rows)", Math.Round(best));
        best = 0;
        for (int round = 0; round < 3; round++)
        {
            var clock = Stopwatch.StartNew();
            int count = 0;
            await foreach (var row in client.DecideStreamAsync("Ready?", Arriving(records))) count++;
            Check(count == RowCount, "source stream lost rows");
            best = Math.Max(best, RowCount / clock.Elapsed.TotalSeconds);
        }
        Report($"rows per second, DecideStreamAsync over an async source (stub, best of 3, {RowCount} rows)", Math.Round(best));
        var ask = new System.Text.Json.Nodes.JsonObject
        {
            ["operation"] = "ask", ["question"] = new System.Text.Json.Nodes.JsonObject { ["function"] = "decide", ["question"] = "Ready?" },
            ["records"] = new System.Text.Json.Nodes.JsonArray(records.Select(record => (System.Text.Json.Nodes.JsonNode?)record).ToArray()),
        };
        best = 0;
        for (int round = 0; round < 3; round++)
        {
            var clock = Stopwatch.StartNew();
            int count = client.Call(ask).Count();
            Check(count == RowCount, "general call lost rows");
            best = Math.Max(best, RowCount / clock.Elapsed.TotalSeconds);
        }
        Report($"rows per second, blocking general Call (stub, best of 3, {RowCount} rows)", Math.Round(best));
    }

    // A stream that has read one row and waits for its caller holds no thread.
    private static async Task OpenStreams()
    {
        await using var client = new ThinkThenClient(new() { Backend = Backend.Stub });
        Successful(await client.DecideAsync("Ready?", "warm"));
        int before = OsThreads();
        var open = new List<IAsyncEnumerator<Row<bool, string>>>();
        for (int index = 0; index < StreamCount; index++)
        {
            var rows = client.DecideStreamAsync("Ready?", new[] { "alpha", "beta" }).GetAsyncEnumerator();
            Check(await rows.MoveNextAsync(), "open stream gave no first row");
            open.Add(rows);
        }
        int added = OsThreads() - before;
        Report("100 open streams: added OS threads", added);
        foreach (var rows in open)
        {
            Check(await rows.MoveNextAsync() && !await rows.MoveNextAsync(), "open stream lost its second row");
            await rows.DisposeAsync();
        }
        // The core runs each open call on a thread of its own; open the same 100 calls through
        // the blocking general call, which reads on this thread, to count only the core's.
        var ask = new System.Text.Json.Nodes.JsonObject
        {
            ["operation"] = "ask", ["question"] = new System.Text.Json.Nodes.JsonObject { ["function"] = "decide", ["question"] = "Ready?" },
            ["records"] = new System.Text.Json.Nodes.JsonArray("alpha", "beta"),
        };
        before = OsThreads();
        var general = new List<IEnumerator<System.Text.Json.JsonElement>>();
        for (int index = 0; index < StreamCount; index++)
        {
            var rows = client.Call((System.Text.Json.Nodes.JsonObject)ask.DeepClone()).GetEnumerator();
            Check(rows.MoveNext(), "open general call gave no first row");
            general.Add(rows);
        }
        int core = OsThreads() - before;
        Report("100 open blocking general calls: added OS threads, the core's own", core);
        foreach (var rows in general) rows.Dispose();
        Report("100 open streams: added OS threads beyond the core's", added - core);
        Check(added - core < 10, $"100 open streams added {added - core} threads beyond the core's; the layer must hold no thread per stream");
    }

    private static ThinkThenClient HeldClient(Fixture held) => new(new()
    {
        Backend = Backend.SystemOne, Url = new Uri(held.Url), ApiKey = ApiKey.From("synthetic-loopback-key"),
        Retry = new() { MaxRetries = 0, AttemptTimeout = TimeSpan.FromSeconds(60) }
    });

    // 100 async reads wait on a held backend; the standard pool still runs other work at once,
    // and one cancel from this thread ends every wait.
    private static async Task HeldReads(string loopback)
    {
        await using var held = await Fixture.Start(loopback, "--held", "body");
        await using var client = HeldClient(held);
        int before = OsThreads();
        int pool = ThreadPool.ThreadCount;
        using var stop = new CancellationTokenSource();
        var pending = Enumerable.Range(0, StreamCount)
            .Select(index => client.DecideAsync("Ready?", "alpha " + index, cancellationToken: stop.Token)).ToArray();
        var clock = Stopwatch.StartNew();
        Check(await held.Command("arrived " + StreamCount) == "arrived", "async reads did not all reach the backend");
        Report("100 waiting async reads: milliseconds until all reached the backend", clock.ElapsedMilliseconds);
        Report("100 waiting async reads: added OS threads", OsThreads() - before);
        Report("100 waiting async reads: pool threads before, during", $"{pool}, {ThreadPool.ThreadCount}");
        long delay = await PoolDelay();
        Report("100 waiting async reads: milliseconds before new pool work ran", delay);
        Check(delay < 1000, $"100 waiting reads starved the standard pool for {delay} ms");
        clock.Restart();
        stop.Cancel();
        int cancelled = 0;
        foreach (var read in pending)
        {
            try { await read; }
            catch (OperationCanceledException error) when (error.CancellationToken == stop.Token) { cancelled++; }
        }
        Report("cancel 100 waiting reads from another thread: milliseconds", clock.ElapsedMilliseconds);
        Check(cancelled == StreamCount, $"only {cancelled} waiting reads were cancelled");
    }

    // Closing a client cancels its waiting calls and waits for them; other work runs meanwhile.
    private static async Task OtherWorkWhileClosing(string loopback)
    {
        await using var held = await Fixture.Start(loopback, "--held", "body");
        var client = HeldClient(held);
        var reads = Enumerable.Range(0, 8).Select(index => client.DecideAsync("Ready?", "alpha " + index)).ToArray();
        Check(await held.Command("arrived 8") == "arrived", "reads did not reach the backend");
        Task closing = client.DisposeAsync().AsTask();
        long delay = await PoolDelay();
        Report("closing a client with 8 waiting reads: milliseconds before new pool work ran", delay);
        Check(delay < 1000, "closing a client stopped other work");
        await closing;
        foreach (var read in reads)
        {
            try { await read; throw new Exception("a held read survived its client"); }
            catch (OperationCanceledException) { }
        }
    }

    // An audit cannot stop part way, but a cancel wakes its read and the free returns at once, so
    // the close does not wait for it, and new pool work still starts at once. A twin of the Python
    // layer's test.
    private static async Task BusyAuditClose()
    {
        await using var client = new ThinkThenClient(new() { Backend = Backend.Stub });
        var sample = await client.DecideAsync("Ready?", "ready");
        const int count = 100_000;
        var source = new System.Text.Json.Nodes.JsonObject { ["question_identity"] = sample.Source.QuestionIdentity, ["backend"] = "stub", ["model"] = sample.Source.Model };
        var rows = new System.Text.Json.Nodes.JsonArray();
        var key = new System.Text.Json.Nodes.JsonArray();
        var cases = new System.Text.Json.Nodes.JsonArray();
        for (int index = 1; index <= count; index++)
        {
            cases.Add(index);
            rows.Add(new System.Text.Json.Nodes.JsonObject { ["function"] = "decide", ["position"] = index, ["id"] = index, ["source"] = source.DeepClone(), ["status"] = "answered", ["answer"] = true, ["probability"] = 0.9 });
            key.Add(new System.Text.Json.Nodes.JsonObject { ["case_id"] = index, ["question_identity"] = sample.Source.QuestionIdentity, ["gold"] = index % 2 == 0 });
        }
        var request = new System.Text.Json.Nodes.JsonObject
        {
            ["operation"] = "audit",
            ["manifest"] = new System.Text.Json.Nodes.JsonObject
            {
                ["version"] = 1, ["question"] = new System.Text.Json.Nodes.JsonObject { ["function"] = "decide", ["question"] = "Ready?" }, ["name"] = null,
                ["question_identity"] = sample.Source.QuestionIdentity, ["function"] = "decide", ["backend"] = "stub", ["model"] = sample.Source.Model,
                ["input_representation"] = "text/v1", ["offset_unit"] = "utf8", ["expected_cases"] = cases,
            },
            ["rows"] = rows, ["key"] = key,
        };
        using var stop = new CancellationTokenSource();
        Task reading = Task.Run(async () =>
        {
            try { await foreach (var _ in client.CallAsync(request, stop.Token)) { } throw new Exception("a cancelled audit finished"); }
            catch (OperationCanceledException) { }
        });
        // The client counts the audit once it runs, after the request is read.
        var waited = Stopwatch.StartNew();
        while (client.Usage.ActiveCalls == 0)
        {
            Check(!reading.IsCompleted, "the read ended before the audit ran");
            Check(waited.Elapsed < TimeSpan.FromMinutes(2), "the audit did not start in two minutes");
            await Task.Delay(5);
        }
        var clock = Stopwatch.StartNew();
        stop.Cancel();
        long longest = 0;
        while (!reading.IsCompleted) longest = Math.Max(longest, await PoolDelay());
        await reading;
        long took = clock.ElapsedMilliseconds;
        Report("closing a busy audit: milliseconds, longest wait for new pool work", $"{took}, {longest}");
        Check(took < 500, $"the audit closed in {took} ms, so its close waited for it");
        Check(longest < 1000, $"new pool work waited {longest} ms while an audit closed");
    }
}
