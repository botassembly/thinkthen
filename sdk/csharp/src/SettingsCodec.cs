using System.Text.Json;
using System.Text.Json.Nodes;
using System.Text.Json.Serialization;
namespace ThinkThen;

/// <summary>Serializes client settings without exposing credentials.</summary>
public sealed class ThinkThenOptionsConverter : JsonConverter<ThinkThenOptions>
{
    /// <summary>Serializes client settings without exposing credentials.</summary>
    public ThinkThenOptionsConverter() { }
    /// <summary>Reads settings as written. The library checks them when a client opens with them, so a member C# cannot hold is kept and sent as it was read.</summary>
    public override ThinkThenOptions Read(ref Utf8JsonReader reader, Type type, JsonSerializerOptions options)
    {
        JsonNode? node = JsonNode.Parse(ref reader);
        // Settings are an object; anything else has no place in a client's request.
        if (node is not JsonObject value) throw Errors.Layer("usage.settings");
        var read = new ThinkThenOptions { Read = value };
        string? Text(string name) => value[name] is JsonValue text && text.TryGetValue(out string? result) ? result : null;
        if (Text("backend") is string backend) read.Backend = Enum.GetValues<Backend>().Cast<Backend?>().FirstOrDefault(known => Json.Name(known!.Value) == backend);
        read.Model = Text("model");
        if (Uri.TryCreate(Text("url"), UriKind.Absolute, out Uri? url)) read.Url = url;
        if (Text("api_key") is string key) read.ApiKey = ApiKey.From(key);
        if (value["batch"] is JsonValue batch && batch.TryGetValue(out int size)) read.Batch = size;
        if (value["max_requests"] is JsonValue limit && limit.TryGetValue(out ulong requests)) read.MaxRequests = requests;
        if (value["retry"] is JsonObject retry)
            read.Retry = new RetryPolicy
            {
                MaxRetries = retry["max_retries"] is JsonValue retries && retries.TryGetValue(out int count) ? count : null,
                InitialBackoff = Duration(retry["initial_backoff_ms"]),
                AttemptTimeout = Duration(retry["attempt_timeout_ms"]),
            };
        return read;
    }
    private static TimeSpan? Duration(JsonNode? value)
    {
        if (value is not JsonValue number || !number.TryGetValue(out double milliseconds)) return null;
        try { return TimeSpan.FromMilliseconds(milliseconds); }
        catch (Exception error) when (error is OverflowException or ArgumentException) { return null; }
    }
    /// <inheritdoc/>
    public override void Write(Utf8JsonWriter writer, ThinkThenOptions value, JsonSerializerOptions options) => Node(value, false).WriteTo(writer);
    // The settings as the caller gave them: what was read, with each property set replacing its member.
    internal static JsonObject Node(ThinkThenOptions options, bool includeKey)
    {
        JsonObject settings = (JsonObject?)options.Read?.DeepClone() ?? new();
        if (!includeKey) settings.Remove("api_key");
        if (options.Backend is Backend backend) settings["backend"] = Json.Name(backend);
        if (options.Model is string model) settings["model"] = Json.HostText(model, "usage.settings");
        if (options.Url is Uri url) settings["url"] = Json.HostText(url.OriginalString, "usage.settings");
        if (options.Batch is int batch) settings["batch"] = batch;
        if (options.MaxRequests is ulong limit) settings["max_requests"] = limit;
        if (includeKey && options.ApiKey is ApiKey key) settings["api_key"] = Json.HostText(key.Value, "usage.settings");
        if (options.Retry is RetryPolicy retry)
        {
            JsonObject policy = settings["retry"] as JsonObject ?? new();
            if (retry.MaxRetries is int retries) policy["max_retries"] = retries;
            // Times go down as the caller wrote them; the library refuses what it cannot use.
            if (retry.InitialBackoff is TimeSpan initial) policy["initial_backoff_ms"] = initial.TotalMilliseconds;
            if (retry.AttemptTimeout is TimeSpan attempt) policy["attempt_timeout_ms"] = attempt.TotalMilliseconds;
            settings["retry"] = policy;
        }
        return settings;
    }
}
