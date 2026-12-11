using System.Text.Json;
using System.Text.Json.Nodes;
using ThinkThen;

internal static partial class Program
{
    private static async Task AdmissionCases(string directory)
    {
        JsonArray samples = JsonNode.Parse(await File.ReadAllTextAsync(Path.Combine(directory, "public-contract", "usage-admission.json")))!.AsArray();
        int count = 0;
        foreach (var sample in samples)
        {
            if (sample!["kind"]!.GetValue<string>() != "admission") continue;
            string name = sample["name"]!.GetValue<string>();
            string boundary = sample["boundary"]!.GetValue<string>();
            string expected = sample["message"]!.GetValue<string>();
            JsonNode input = sample["input"]!;
            string route;
            switch (boundary)
            {
                case "settings":
                    route = "settings read by JsonSerializer.Deserialize<ThinkThenOptions> and sent unchanged when a client opens";
                    break;
                case "toolbox":
                    route = "direct: Toolbox.FromJson admits the saved toolbox unchanged";
                    break;
                case "question":
                    input = new JsonObject { ["entries"] = new JsonObject { ["case"] = new JsonObject { ["question"] = input.DeepClone() } } };
                    Check(expected.StartsWith("question.", StringComparison.Ordinal), "unexpected question diagnostic context");
                    expected = "toolbox.entries.[0].question." + expected["question.".Length..];
                    route = "public projection: raw question inside a saved Toolbox.FromJson entry";
                    break;
                default: throw new Exception($"Unclassified admission boundary: {boundary}");
            }
            try
            {
                if (boundary == "settings") { using var _ = new ThinkThenClient(JsonSerializer.Deserialize<ThinkThenOptions>(input.ToJsonString(), JsonOptions)); }
                else _ = Toolbox.FromJson(input.ToJsonString());
                throw new Exception($"Accepted admission case: {name}");
            }
            catch (ThinkThenException error)
            {
                Check(error.Code == sample["code"]!.GetValue<string>(), $"admission code: {name}");
                Check(error.Message == expected, $"admission message: {name}: {error.Message} != {expected}");
                Check(!error.Message.Contains("secret-placeholder", StringComparison.Ordinal), $"admission leaked a secret: {name}");
            }
            Console.WriteLine($"C# admission: {name}: {route}");
            count++;
        }
        Check(count > 0, "No C# admission cases classified");
    }

    private enum ShippingThenBilling { Shipping, Billing }

    // Feature: a refusal C# makes in a case the library also refuses has the library's code and words.
    private static async Task LayerRefusalCases(string directory)
    {
        var fixture = JsonNode.Parse(await File.ReadAllTextAsync(Path.Combine(directory, "public-contract", "layer-refusals.json")))!;
        var toolbox = Toolbox.Parse(fixture["toolbox"]!.ToJsonString());
        await using var client = new ThinkThenClient(new() { Backend = Backend.Stub });
        var form = (await client.AnnotateAsync(new AnnotationQuestions { { "topic", ChooseQuestion.Create("Which topic?", new[] { "billing", "shipping" }) } }, "alpha")).Answer;
        int count = 0;
        foreach (var sample in fixture["cases"]!.AsArray())
        {
            string name = sample!["name"]!.GetValue<string>();
            Func<object> refused;
            if (sample["boundary"]!.GetValue<string>() == "saved")
            {
                // C#'s own saved read and selection, which the library refuses in C#'s words.
                var entries = new JsonObject();
                foreach (var (entryName, question) in sample["toolbox"]!.AsObject()) entries[entryName] = new JsonObject { ["question"] = question!.DeepClone() };
                string saved = new JsonObject { ["entries"] = entries }.ToJsonString();
                string selected = sample["select"]!["name"]!.GetValue<string>();
                refused = () => Toolbox.FromJson(saved).Filter(selected);
            }
            else if (sample["boundary"]!.GetValue<string>() == "toolbox")
            {
                var select = sample["select"]!;
                string entry = select["name"]!.GetValue<string>();
                if (select["labels"] is JsonArray labels)
                {
                    Check(labels.Select(word => word!.GetValue<string>()).SequenceEqual(["shipping", "billing"]), $"layer refusal labels are not ShippingThenBilling's: {name}");
                    Check(select["function"]!.GetValue<string>() == "choose", $"unclassified enum selection: {name}");
                    refused = () => toolbox.Choose<ShippingThenBilling>(entry);
                }
                else refused = select["function"]!.GetValue<string>() switch
                {
                    "decide" => () => toolbox.Decide(entry),
                    var function => throw new Exception($"Unclassified layer refusal selection: {function}"),
                };
            }
            else
            {
                string entry = sample["entry"]?.GetValue<string>() ?? "topic";
                switch (sample["site"]!.GetValue<string>())
                {
                    case "form_name": case "form_function": refused = () => form.Decide(entry); break;
                    case "saved_domain": refused = () => form.Choose<ShippingThenBilling>(entry); break;
                    case "answer_label":
                        // Create writes a question's words from its enum, and every other enum question is
                        // checked against its saved words first, so a public C# call cannot receive one.
                        Console.WriteLine($"C# layer refusal: {name}: not applicable: an answer word comes only from the question's enum words");
                        continue;
                    case "nonfinite_threshold":
                        Console.WriteLine($"C# layer refusal: {name}: not applicable: only Zig names this site, for a bar its JSON writer cannot carry");
                        continue;
                    default: throw new Exception($"Unclassified layer site: {sample["site"]}");
                }
            }
            try { _ = refused(); throw new Exception($"Accepted layer refusal case: {name}"); }
            catch (ThinkThenException error)
            {
                Check(error.Code == sample["code"]!.GetValue<string>(), $"layer refusal code: {name}: {error.Code}");
                string message = (sample["messages"]?["csharp"] ?? sample["message"])!.GetValue<string>();
                Check(error.Message == message, $"layer refusal message: {name}: {error.Message}");
            }
            Console.WriteLine($"C# layer refusal: {name}");
            count++;
        }
        Check(count > 0, "No C# layer refusal cases ran");
        // What C# writes from an enum it can select back, so Create takes every member in declaration order.
        var domain = fixture["cases"]!.AsArray().First(sample => sample!["site"]?.GetValue<string>() == "saved_domain")!;
        try { _ = ChooseQuestion.Create("Which topic?", new[] { ShippingThenBilling.Billing, ShippingThenBilling.Shipping }); throw new Exception("Create accepted members out of declaration order"); }
        catch (ThinkThenException error)
        {
            Check(error.Code == domain["code"]!.GetValue<string>() && error.Message == domain["message"]!.GetValue<string>(), $"Create order refusal: {error.Code}: {error.Message}");
        }
        _ = ChooseQuestion.Create("Which topic?", new[] { ShippingThenBilling.Shipping, ShippingThenBilling.Billing });
        Console.WriteLine("C# layer refusal: Create takes the enum's members in declaration order");
    }

    // Feature: installed C# questions execute the shared option boundaries.
    private static async Task SharedOptions(string path)
    {
        var samples = JsonNode.Parse(await File.ReadAllTextAsync(path))!.AsArray();
        foreach (var sample in samples)
        {
            ThinkThenOptions settings = sample!["client"]!.Deserialize<ThinkThenOptions>(JsonOptions)!;
            await using var client = new ThinkThenClient(settings);
            JsonNode request = sample["request"]!;
            if (sample["expected_error"] is JsonNode code)
                await Code(code.GetValue<string>(), () =>
                {
                    if (request["question"]!["function"]!.GetValue<string>() == "annotate")
                    {
                        var rejected = AnnotationQuestions.Parse(request["question"]!["questions"]!.ToJsonString());
                    }
                    else
                    {
                        var rejected = Toolbox.Parse(new JsonObject { ["case"] = request["question"]!.DeepClone() }.ToJsonString());
                    }
                    return Task.CompletedTask;
                });
            else
            {
                JsonNode actual = await ContractRows(client,request,default,new());
                JsonNode equivalent = await ContractRows(client,sample["equivalent_request"]!,default,new());
                Check(JsonNode.DeepEquals(WithoutMessages(actual),WithoutMessages(ExpectedProjection(request,sample["expected"]!))), $"shared C# options changed: {sample["name"]}");
                Check(JsonNode.DeepEquals(actual,equivalent), "equivalent typed options changed the rows");
            }
        }
    }

    private static async Task Conformance(string directory, string loopback)
    {
        JsonNode manifest = JsonNode.Parse(await File.ReadAllTextAsync(Path.Combine(directory, "manifest.json")))!;
        foreach (var backend in manifest["backends"]!.AsArray())
        foreach (var name in manifest["cases"]!.AsArray())
        {
            string path = Path.Combine(directory, name!.GetValue<string>());
            JsonNode fixture = JsonNode.Parse(await File.ReadAllTextAsync(path))!;
            JsonNode request = fixture["request"]!;
            await using var server = await Fixture.Start(loopback, path);
            JsonObject settings = manifest["client"]!.DeepClone().AsObject();
            if (fixture["client"] is JsonObject overrides)
                foreach (var field in overrides) settings[field.Key] = field.Value?.DeepClone();
            settings["backend"] = backend!.DeepClone();
            settings["url"] = server.Url;
            ThinkThenClient Client()
            {
                ThinkThenOptions options = settings.Deserialize<ThinkThenOptions>(JsonOptions)!;
                options.ApiKey = ApiKey.From("synthetic-loopback-key");
                return new ThinkThenClient(options);
            }
            using var stop = new CancellationTokenSource();
            bool cancelled = fixture["cancelled"]?.GetValue<bool>() ?? false;
            if (cancelled) stop.Cancel();
            if (fixture["expected"] is JsonObject failure)
            {
                var output = new JsonArray();
                try
                {
                    await using var rejected = Client();
                    await ContractRows(rejected, request, stop.Token, output);
                    throw new Exception($"Expected admission failure: {name}");
                }
                catch (ThinkThenException error)
                {
                    Check(output.Count == 0, "admission returned rows");
                    Check(error.Code == failure["error"]!.GetValue<string>(), "admission error code");
                    Check(error.HttpStatus == failure["http_status"]?.GetValue<int>(), "call error HTTP status");
                }
                catch (OperationCanceledException error)
                {
                    Check(cancelled && output.Count == 0 && error.CancellationToken == stop.Token, "pre-cancelled call lost its token or returned rows");
                    Check(failure["error"]!.GetValue<string>() == "local.cancelled", "unexpected cancellation");
                }
                Check(int.Parse(await server.Command("count")) == fixture["requests"]!.GetValue<int>(), "admission sent a request");
                continue;
            }
            await using var client = Client();
            JsonNode actual = await ContractRows(client, request, stop.Token, new());
            var checkedRows=actual is JsonArray array ? array : actual["failed"]!.AsArray();
            foreach (var row in checkedRows)
            {
                Check(row!["source"]!["backend"]!.GetValue<string>() == backend.GetValue<string>(), "row source backend");
                Check(row["source"]!["model"]!.GetValue<string>() == settings["model"]!.GetValue<string>(), "row source model");
                Check(row["source"]!["question_identity"]!.GetValue<string>().Length > 0, "row source identity");
                Check(row["source"]!["name"]?.GetValue<string>() == request["name"]?.GetValue<string>(), "execution name changed");
                if (row["source"]!["name"] is JsonNode executionName)
                    row["source"] = new JsonObject { ["name"] = executionName.DeepClone() };
                else row.AsObject().Remove("source");
            }
            JsonNode expected = ExpectedProjection(request,fixture["expected"]!);
            Check(JsonNode.DeepEquals(WithoutMessages(actual), WithoutMessages(expected)),
                $"{backend}/{name}: {actual} != {expected}");
            int requests = int.Parse(await server.Command("count"));
            int finiteRequests = fixture["requests"]!.GetValue<int>();
            Check(requests == finiteRequests,
                $"{backend}/{name}: sent {requests} requests, expected exactly {finiteRequests}");
        }
        await SourceCases(directory, loopback, manifest);
    }

    private sealed class Held { [System.Text.Json.Serialization.JsonPropertyName("text")] public string Text { get; init; } = ""; }

    // Feature: a filter over records made one at a time frees each declined record once the call has
    // settled it, so it holds only the records in flight and the failed ones.
    private static async Task SourceCases(string directory, string loopback, JsonNode manifest)
    {
        foreach (var backend in manifest["backends"]!.AsArray())
        foreach (var name in manifest["source_cases"]!.AsArray())
        {
            string path = Path.Combine(directory, name!.GetValue<string>());
            JsonNode fixture = JsonNode.Parse(await File.ReadAllTextAsync(path))!;
            JsonNode source = fixture["source"]!, expected = fixture["expected"]!;
            int Number(string field) => source[field]!.GetValue<int>();
            var made = new List<WeakReference>();
            int given = 0;
            async IAsyncEnumerable<Held> Records()
            {
                for (int n = 1; n <= Number("count"); n++)
                {
                    given = Math.Max(given, Alive());
                    string text = source["empty_every"] is not null && n % Number("empty_every") == Number("empty_from") ? ""
                        : source[n % 2 == 1 ? "odd" : "even"]!.GetValue<string>().Replace("{n}", n.ToString(System.Globalization.CultureInfo.InvariantCulture));
                    var record = new Held { Text = text };
                    made.Add(new WeakReference(record));
                    await Task.Yield();
                    yield return record;
                }
            }
            int Alive()
            {
                GC.Collect(); GC.WaitForPendingFinalizers(); GC.Collect();
                return made.Count(reference => reference.IsAlive);
            }
            await using var server = await Fixture.Start(loopback, path);
            JsonObject settings = manifest["client"]!.DeepClone().AsObject();
            foreach (var field in fixture["client"]!.AsObject()) settings[field.Key] = field.Value?.DeepClone();
            settings["backend"] = backend!.DeepClone();
            settings["url"] = server.Url;
            ThinkThenOptions options = settings.Deserialize<ThinkThenOptions>(JsonOptions)!;
            options.ApiKey = ApiKey.From("synthetic-loopback-key");
            // The filter runs in its own method, so its state machine and the failure it caught,
            // which hold the failed records, are gone before the count after the call.
            async Task<(int Kept, int Peak, ulong[] Failed)> Run()
            {
                int kept = 0, peak = 0;
                ulong[] failed = [];
                await using var client = new ThinkThenClient(options);
                try
                {
                    var question = fixture["request"]!["question"]!["question"]!.GetValue<string>();
                    await foreach (var record in client.FilterAsync(question, Records(), new FilterOptions { Field = Pointer.From("/text") }))
                    {
                        Check(record.Text.StartsWith("keep", StringComparison.Ordinal), $"kept {record.Text}");
                        kept++;
                        peak = Math.Max(peak, Alive());
                    }
                }
                catch (FailedException error)
                {
                    Check(error.Code == expected["error"]?.GetValue<string>(), $"source case error {error.Code}");
                    failed = error.Rows.Select(row => row.Position).ToArray();
                    foreach (var row in error.Rows)
                        Check((row.Item as Held)?.Text == expected["failed_item"]!.GetValue<string>(), $"failed row {row.Position} lost its record");
                }
                return (kept, peak, failed);
            }
            var (kept, keptPeak, failed) = await Run();
            int peak = Math.Max(keptPeak, given);
            // The runtime may still hold the last exception thrown on a thread, and with it the
            // failed records, so give it a few rounds.
            int after = Alive();
            // Only the failed records may linger that way: more than that fails at once.
            for (int round = 0; round < 20 && after > expected["held_after"]!.GetValue<int>() && after <= failed.Length; round++)
            {
                try { throw new InvalidOperationException("release the last thrown exception"); } catch (InvalidOperationException) { }
                await Task.Delay(50);
                after = Alive();
            }
            Console.WriteLine($"C# source case {name} on {backend}: {after} held after the call");
            Check(kept == expected["kept"]!.GetValue<int>(), $"source case kept {kept}");
            Check(failed.SequenceEqual(expected["failed"]!.AsArray().Select(at => at!.GetValue<ulong>())), $"source case failed {string.Join(",", failed)}");
            Check(peak <= expected["max_held"]!.GetValue<int>(), $"source case held {peak} records at once");
            Check(after == expected["held_after"]!.GetValue<int>(), $"source case held {after} records after the call");
            Console.WriteLine($"C# source case {name} on {backend}: at most {peak} held");
        }
    }

    private static async Task<JsonNode> ContractRows(
        ThinkThenClient client, JsonNode request, CancellationToken token, JsonArray output)
    {
        JsonNode question = request["question"]!;
        string function = question["function"]!.GetValue<string>();
        // This driver maps host arguments only. Shared admission owns validation.
        JsonElement[] records = request["records"]!.AsArray()
            .Select(node => JsonSerializer.SerializeToElement(node)).ToArray();
        var source = Records(records, token);
        string? executionName = request["name"]?.GetValue<string>();
        string entryName = "case";
        Toolbox? toolbox = function == "annotate" ? null : Toolbox.Parse(
            new JsonObject { [entryName] = question.DeepClone() }.ToJsonString(), token);
        switch (function)
        {
            case "decide":
                return await Rows(client.DecideStreamAsync(toolbox!.Decide(entryName), source, name: executionName, cancellationToken: token), output);
            case "choose":
                return await Rows(client.ChooseStreamAsync(toolbox!.Choose(entryName), source, name: executionName, cancellationToken: token), output);
            case "tag":
                return await Rows(client.TagStreamAsync(toolbox!.Tag(entryName), source, name: executionName, cancellationToken: token), output);
            case "score":
                return await Rows(client.ScoreStreamAsync(toolbox!.Score(entryName), source, name: executionName, cancellationToken: token), output);
            case "find":
                return await Rows(client.FindStreamAsync(toolbox!.Find(entryName), source, name: executionName, cancellationToken: token), output);
            case "recognize":
                return await Rows(client.RecognizeStreamAsync(toolbox!.Recognize(entryName), source, name: executionName, cancellationToken: token), output);
            case "relate":
                return await Rows(client.RelateStreamAsync(toolbox!.Relate(entryName), source, name: executionName, cancellationToken: token), output);
            case "annotate":
                Pointer? field = question["field"] is JsonNode pointer ? Pointer.From(pointer.GetValue<string>()) : null;
                return await Rows(client.AnnotateStreamAsync(AnnotationQuestions.Parse(question["questions"]!.ToJsonString(), token), source,
                    new() { Field = field }, name: executionName, cancellationToken: token), output);
            case "filter":
                var projection=new JsonObject { ["kept"]=new JsonArray(),["failed"]=new JsonArray() };
                try
                {
                    await foreach(var item in client.FilterAsync(toolbox!.Filter(entryName),source,name:executionName,cancellationToken:token))
                        projection["kept"]!.AsArray().Add(JsonNode.Parse(item.GetRawText()));
                }
                catch(FailedException error)
                {
                    foreach(var failure in error.Rows)
                    {
                        Check(((JsonElement)failure.Item!).GetRawText()==records[checked((int)failure.Position-1)].GetRawText(),"failed filter rows retain the original record value");
                        projection["failed"]!.AsArray().Add(Row((Row<bool,JsonElement>)failure));
                    }
                }
                return projection;
            case "rank":
                await foreach(var row in client.RankAsync(toolbox!.Rank(entryName),source,name:executionName,cancellationToken:token))
                {
                    Check(row.Item.GetRawText()==records[checked((int)row.Position-1)].GetRawText(),"rank joins originals by input position");
                    output.Add(Row(row));
                }
                return output;
            default: throw new Exception($"unknown canonical function {function}");
        }
    }

    private static JsonNode ExpectedProjection(JsonNode request,JsonNode expected)
    {
        if(request["question"]!["function"]!.GetValue<string>()!="filter"||expected is not JsonArray rows) return expected.DeepClone();
        var result=new JsonObject { ["kept"]=new JsonArray(),["failed"]=new JsonArray() };
        foreach(var row in rows)
        {
            if(row!["status"]!.GetValue<string>()=="failed") result["failed"]!.AsArray().Add(row.DeepClone());
            else if(row["answer"]!.GetValue<bool>()) result["kept"]!.AsArray().Add(request["records"]![checked((int)row["position"]!.GetValue<ulong>()-1)]?.DeepClone());
        }
        return result;
    }

    private static JsonNode WithoutMessages(JsonNode value)
    {
        JsonNode copy = value.DeepClone();
        void Visit(JsonNode? node)
        {
            if (node is JsonArray array) foreach (var child in array) Visit(child);
            if (node is not JsonObject obj) return;
            if (obj["error"] is JsonObject error) error.Remove("message");
            foreach (var child in obj) Visit(child.Value);
        }
        Visit(copy);
        return copy;
    }
}
