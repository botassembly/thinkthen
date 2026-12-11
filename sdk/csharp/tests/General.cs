using System.Text.Json;
using System.Text.Json.Nodes;
using ThinkThen;

internal static partial class Program
{
    // The general call reaches operations C# has no typed function for, in both waiting styles.
    private static async Task GeneralCases()
    {
        await using var client = new ThinkThenClient(new() { Backend = Backend.Stub });
        JsonElement described = client.Call(new JsonObject { ["operation"] = "describe" }).Single();
        Check(described.GetProperty("operations").EnumerateArray().Any(operation => operation.GetProperty("name").GetString() == "usage"),
            "describe through the general call lost its operations");
        int usages = 0;
        await foreach (JsonElement usage in client.CallAsync(new JsonObject { ["operation"] = "usage" }))
        { Check(usage.GetProperty("attempts").GetUInt64() == 0, "stub usage reported a request"); usages++; }
        Check(usages == 1, "usage gave other than one result");
        var ask = new JsonObject
        {
            ["operation"] = "ask", ["question"] = new JsonObject { ["function"] = "decide", ["question"] = "Ready?" },
            ["records"] = new JsonArray("alpha", null, "beta"),
        };
        var rows = client.Call(ask).ToList();
        Check(rows.Count == 3 && rows.Select(row => row.GetProperty("position").GetUInt64()).SequenceEqual(new ulong[] { 1, 2, 3 }),
            "general ask lost or reordered rows");
        Check(rows[1].GetProperty("status").GetString() == "failed", "a failed record stopped the general call");
        await Code("usage.question", async () => { await foreach (var _ in client.CallAsync(new JsonObject { ["operation"] = "no such operation" })) { } });
        using var stop = new CancellationTokenSource();
        stop.Cancel();
        try { _ = client.Call(ask, stop.Token).ToList(); throw new Exception("a cancelled general call ran"); }
        catch (OperationCanceledException error) { Check(error.CancellationToken == stop.Token, "cancellation lost its token"); }
        Console.WriteLine("C# general call reaches describe and usage, blocking and async.");
    }
}
