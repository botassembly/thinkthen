using System.Text.Json.Nodes;
using ThinkThen;

internal static partial class Program
{
    // C#'s own enums read the library's names; compare them with the engine-owned schema.
    private static async Task Registry(string registry)
    {
        JsonNode schema = JsonNode.Parse(await File.ReadAllTextAsync(registry))!;
        CheckEnum<Backend>(schema, "backends");
        CheckEnum<Function>(schema, "functions");
        CheckEnum<Status>(schema, "statuses");
    }
    private static void CheckEnum<T>(JsonNode schema, string key) where T : struct, Enum
    {
        var actual = Enum.GetNames<T>().Select(name => name.ToLowerInvariant()).ToHashSet();
        var expected = schema[key]!.AsArray().Select(value => value!["name"]!.GetValue<string>()).ToHashSet();
        Check(actual.SetEquals(expected), $"{typeof(T).Name} names differ from contract");
    }
}
