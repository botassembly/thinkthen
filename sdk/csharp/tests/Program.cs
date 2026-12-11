using System.Runtime.CompilerServices;
using System.Text.Json;
using System.Text.Json.Nodes;
using System.Text.Json.Serialization;
using ThinkThen;

internal static partial class Program
{
    private static readonly JsonSerializerOptions JsonOptions = new()
    {
        PropertyNamingPolicy = JsonNamingPolicy.SnakeCaseLower,
        DefaultIgnoreCondition = JsonIgnoreCondition.WhenWritingNull
    };

    private static void Check(bool condition, string message)
    {
        if (!condition) throw new Exception(message);
    }

    private static async Task Main(string[] args)
    {
        if (args is ["--ideal-host", var scenario]) { await CSharpIdealCases.Run(scenario); return; }
        if (args is ["--interface-only"]) { InterfaceCases(); return; }
        if (args is ["--waiting", var held]) { await WaitingCases(held); return; }
        if (args is ["--description-admission"]) { DescriptionAdmissionCases(); return; }
        // The library reads THINKTHEN_BACKEND from the process environment, which .NET cannot
        // change for native code once running, so the gate sets it for each of these runs.
        if (args is ["--backend-environment", "default"])
        {
            await using var defaultClient = new ThinkThenClient();
            Check((await defaultClient.DecideAsync("Ready?", "alpha")).Source.Backend == Backend.Stub, "default client ignored THINKTHEN_BACKEND");
            Console.WriteLine("C# default client follows THINKTHEN_BACKEND.");
            return;
        }
        if (args is ["--backend-environment", "explicit"])
        {
            await using var explicitClient = new ThinkThenClient(new() { Backend = Backend.Stub });
            Check((await explicitClient.DecideAsync("Ready?", "alpha")).Source.Backend == Backend.Stub, "environment overrode an explicit backend");
            Console.WriteLine("C# explicit backend overrides THINKTHEN_BACKEND.");
            return;
        }
        if (args is ["--backend-empty"])
        {
            Check(Environment.GetEnvironmentVariable("THINKTHEN_BACKEND") == "", "runner did not preserve an empty backend environment value");
            await Code("usage.backend", () => { using var client = new ThinkThenClient(); return Task.CompletedTask; });
            Console.WriteLine("C# empty backend environment refused by shared admission.");
            return;
        }
        if (args is ["--load-failure", var attempted])
        {
            for (int attempt = 0; attempt < 2; attempt++)
            {
                try
                {
                    using var client = new ThinkThenClient(new() { Backend = Backend.Stub });
                    throw new Exception("unloadable engine was accepted");
                }
                catch (ThinkThenException error)
                {
                    Check(error is SetupException && error.Code == "local.io" && error.Message.Contains(attempted, StringComparison.Ordinal),
                        "load failure lost its code or path: " + error.Message);
                }
            }
            return;
        }
        if (args is ["--rank-snapshot"]) { await RankSnapshotCases(); return; }
        if (args is ["--surface-interface"]) { await InterfaceNativeCases(); return; }
        if (args is ["--handle-counts"]) { await HandleCountCases(); return; }
        if (args is ["--stress-adapter"]) { await StressAdapter(); return; }
        if (args is ["--abi-refusal"])
        {
            await Code("usage.abi", async () =>
            {
                await using var client = new ThinkThenClient(new() { Backend = Backend.Stub });
                await client.DecideAsync("Ready?", "alpha");
            });
            return;
        }
        if (args is [var construction, "--stub-only"])
        {
            InterfaceCases();
            await UsageCases();
            await Construction(construction);
            return;
        }
        Check(args.Length == 3, "supply construction file, canonical conformance directory and loopback executable");
        InterfaceCases();
        (string Name, Func<Task> Run)[] groups =
        [
            ("native interface", InterfaceNativeCases),
            ("general call", GeneralCases),
            ("usage", UsageCases),
            ("construction", () => Construction(args[0])),
            ("admission", () => AdmissionCases(args[1])),
            ("layer refusals", () => LayerRefusalCases(args[1])),
            ("conformance", () => Conformance(Path.Combine(args[1], "typed"), args[2])),
            ("options", () => OptionCases(args[1])),
            ("shared options", () => SharedOptions(Path.Combine(args[1],"..","construction","options.json"))),
            ("SDK usage errors", SdkUsageErrors),
            ("saved toolbox", () => SavedToolbox(Path.Combine(args[1], "toolbox"))),
            ("host behavior", () => HostBehavior(args[2], args[1])),
            ("encoder causes", EncoderCauses),
            ("lifetime", () => LifetimeCases(args[2])),
            ("stream threads", StreamThreads),
            ("registry", () => Registry(Path.Combine(Path.GetDirectoryName(args[1])!, "schemas", "contract.json"))),
        ];
        var failures = new List<Exception>();
        foreach (var group in groups)
        {
            try { await group.Run(); Console.WriteLine("PASS C# SDK " + group.Name); }
            catch (Exception error) { failures.Add(error); Console.Error.WriteLine("FAIL C# SDK " + group.Name + ": " + error); }
        }
        if (failures.Count != 0) throw new AggregateException(failures);
        Console.WriteLine("Installed C# public API consumer completed.");
    }

    private static JsonNode Row<A, D>(Row<A, D> row) =>
        JsonSerializer.SerializeToNode(row, JsonOptions)
        ?? throw new Exception("row serialized as null");

    private static async IAsyncEnumerable<T> Records<T>(IEnumerable<T> records,
        [EnumeratorCancellation] CancellationToken cancellationToken = default)
    {
        foreach (T record in records)
        {
            cancellationToken.ThrowIfCancellationRequested();
            yield return record;
            await Task.Yield();
        }
    }

    private static async Task<JsonArray> Rows<A, D>(IAsyncEnumerable<Row<A, D>> rows, JsonArray? output = null)
    {
        JsonArray result = output ?? new();
        await foreach (var row in rows) result.Add(Row(row));
        return result;
    }

    private static async Task<Row<A,T>> CallFailed<A,T>(Task<Row<A,T>> task)
    {
        try { await task; }
        catch(FailedException error)
        {
            Check(error.Rows.Count==1,"a failed scalar call retains one own row");
            return (Row<A,T>)error.Rows[0];
        }
        throw new Exception("scalar failure did not fail the call");
    }

    private static async Task Code(string code, Func<Task> action)
    {
        try { await action(); }
        catch (ThinkThenException error)
        {
            Check(error.Code == code, $"expected {code}, got {error.Code}: {error.Message}");
            return;
        }
        catch(FailedException error)
        {
            Check(error.Code==code,$"expected {code}, got {error.Code}"); return;
        }
        throw new Exception($"expected {code}");
    }

    private static T Case<T>(object row) where T : class =>
        row as T ?? throw new Exception($"expected {typeof(T).Name}, got {row.GetType().Name}");

    private static async Task Cancelled(Task task, CancellationToken token = default)
    {
        try { await task; }
        catch (OperationCanceledException error)
        {
            Check(!token.CanBeCanceled || error.CancellationToken == token,
                "cancellation must preserve the supplied effective token");
            return;
        }
        throw new Exception("operation ignored cancellation");
    }

    private static async Task Construction(string path)
    {
        await using var client = new ThinkThenClient(new() { Backend = Backend.Stub });
        JsonArray fixtures = JsonNode.Parse(await File.ReadAllTextAsync(path))!.AsArray();
        HashSet<string> functions = new(StringComparer.Ordinal);
        foreach (JsonNode? sample in fixtures)
        {
            JsonNode request = sample!["request"]!;
            functions.Add(request["question"]!["function"]!.GetValue<string>());
            JsonNode actual = await ContractRows(client, request, default, new());
            Check(JsonNode.DeepEquals(actual, ExpectedProjection(request,sample["expected"]!)),
                $"construction {request["question"]!["function"]}: {actual} != {sample["expected"]}");
        }
        Check(functions.SetEquals(Enum.GetNames<Function>().Select(name => name.ToLowerInvariant())),
            "canonical construction must exercise every function through the public API");
    }
}
