using System.Text.Json.Nodes;
using ThinkThen;

// Records the caller already holds go in the request at open; records from a source are sent one
// at a time. Also the bound a kept-only filter over a source keeps, and one test per error class.
internal static partial class Program
{
    private const int BatchRecords = 200;
    private const int BatchSize = 20;

    private static ThinkThenClient LoopbackClient(Fixture server, int? batch = null, ulong? maxRequests = null) => new(new()
    {
        Backend = Backend.SystemOne, Url = new Uri(server.Url), ApiKey = ApiKey.From("synthetic-loopback-key"),
        Batch = batch, MaxRequests = maxRequests, Retry = new() { MaxRetries = 0 },
    });

    private static async IAsyncEnumerable<T> Arriving<T>(IEnumerable<T> records)
    {
        foreach (T record in records) { await Task.Yield(); yield return record; }
    }

    // A reader that pauses after the first row of each batch. Held records still make exactly one
    // backend request per batch; a source the reader drives lets part-filled batches go out.
    private static async Task HeldBatches(string loopback)
    {
        string[] records = Enumerable.Range(0, BatchRecords).Select(index => "record " + index).ToArray();
        ulong held = await PausingReader(loopback, client => client.DecideStreamAsync("Ready?", records));
        Report($"backend requests, {BatchRecords} held records in batches of {BatchSize}, reader pausing", held);
        Check(held == BatchRecords / BatchSize, $"held records made {held} backend requests, not {BatchRecords / BatchSize}");
        ulong streamed = await PausingReader(loopback, client => client.DecideStreamAsync("Ready?", Arriving(records)));
        Report($"backend requests, the same records from an async source, reader pausing", streamed);
    }

    private static async Task<ulong> PausingReader(string loopback, Func<ThinkThenClient, IAsyncEnumerable<Row<bool, string>>> call)
    {
        await using var server = await Fixture.Start(loopback, "--stress", "healthy");
        await using var client = LoopbackClient(server, BatchSize);
        int count = 0;
        await foreach (var row in call(client))
        {
            Check(!row.IsFailed, "a loopback row failed");
            if (count++ % BatchSize == 0) await Task.Delay(150);
        }
        Check(count == BatchRecords, "rows were lost");
        return client.Usage.Attempts;
    }

    // One test per error class that reaches the layer. Internal needs a bug in the library, which
    // no fixed input gives.
    private static async Task ErrorClasses(string loopback)
    {
        await using (var stub = new ThinkThenClient(new() { Backend = Backend.Stub }))
        {
            try { await foreach (var _ in stub.CallAsync(new JsonObject { ["operation"] = "no such operation" })) { } throw new Exception("usage: accepted"); }
            catch (UsageException error) { Check(error.Code == "usage.question", "usage: " + error.Code); }
            var failure = await Failure(() => stub.DecideAsync("Ready?", ""));
            Check(failure.Code == "record.empty", "record: " + failure.Code);
            using var stop = new CancellationTokenSource();
            stop.Cancel();
            try { await stub.DecideAsync("Ready?", "text", cancellationToken: stop.Token); throw new Exception("cancelled: accepted"); }
            catch (OperationCanceledException error) { Check(error.CancellationToken == stop.Token, "cancelled: another token"); }
        }
        await using (var healthy = await Fixture.Start(loopback, "--stress", "healthy"))
        await using (var limited = LoopbackClient(healthy, maxRequests: 0))
        {
            try { await limited.DecideAsync("Ready?", "text"); throw new Exception("setup: accepted"); }
            catch (SetupException error) { Check(error.Code == "local.request-limit", "setup: " + error.Code); }
        }
        await using (var failed = await Fixture.Start(loopback, "--guide-scenario", "failed"))
        await using (var client = LoopbackClient(failed))
        {
            var ask = new JsonObject
            {
                ["operation"] = "ask", ["question"] = new JsonObject { ["function"] = "filter", ["question"] = "Ready?" },
                ["records"] = new JsonArray("alpha", "beta"), ["kept_only"] = true,
            };
            // A backend error that names failed records is a FailedException, whatever its class.
            try { await foreach (var _ in client.CallAsync(ask)) { } throw new Exception("backend: accepted"); }
            catch (FailedException error) { Check(error.Code == "backend.status" && error.HttpStatus == 503, $"backend: {error.Code} {error.HttpStatus}"); }
        }
        // A backend that refuses the first request refuses the whole call, with no failed records.
        string refusal = Path.Combine(Path.GetTempPath(), $"thinkthen-csharp-refusal-{Environment.ProcessId}.json");
        await File.WriteAllTextAsync(refusal, """{"replies":[{"status":401,"body":{"error":"refused"}}]}""");
        try
        {
            await using var refusing = await Fixture.Start(loopback, refusal);
            await using var client = LoopbackClient(refusing, batch: 1);
            try { await client.DecideAsync("Ready?", "alpha"); throw new Exception("backend: a refused call gave an answer"); }
            catch (BackendException error) { Check(error.Code == "backend.status" && error.HttpStatus == 401, $"backend: {error.Code} {error.HttpStatus}"); }
        }
        finally { File.Delete(refusal); }
        Report("error classes reached: usage, record, cancelled, setup, backend; failed records before class", "passed");
    }

    private static async Task<FailedException> Failure(Func<Task> call)
    {
        try { await call(); }
        catch (FailedException error) { return error; }
        throw new Exception("record: accepted");
    }
}
