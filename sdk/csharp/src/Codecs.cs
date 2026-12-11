using System.Text;
using System.Text.Json;
using System.Text.Json.Nodes;
using System.Text.Json.Serialization;
namespace ThinkThen;

// What the library's error JSON becomes in C#: one exception type for each of the six classes,
// after FailedException for an error that names failed records.
internal static class Errors
{
    internal static Exception From(byte[] json, GeneralCall? call = null, Exception? cause = null)
    {
        using var document = JsonDocument.Parse(json);
        var value = document.RootElement;
        RowError error = new(value.GetProperty("code").GetString()!, value.GetProperty("message").GetString()!,
            value.TryGetProperty("http_status", out var status) ? status.GetInt32() : null);
        // An error that names failed records is a FailedException whatever its class.
        if (value.TryGetProperty("failed", out var failed) && failed.GetArrayLength() > 0)
            return new FailedException(error, cause) { FailedRows = failed.EnumerateArray().Select(row => row.Clone()).ToArray() };
        return value.GetProperty("class").GetString() switch
        {
            "usage" => new UsageException(error, cause),
            "setup" => new SetupException(error, cause),
            "backend" => new BackendException(error, cause),
            "record" => new FailedException(error, cause),
            "cancelled" => call?.Cancelled() ?? new OperationCanceledException(error.Message, cause),
            _ => new InternalException(error, cause),
        };
    }

    // The standard error a layer raises itself, worded by the library.
    internal static Exception Layer(string code, Exception? cause = null, string? function = null)
    {
        var request = new JsonObject { ["code"] = code, ["language"] = "csharp" };
        if (function is not null) request["function"] = function;
        return Worded(request, cause);
    }

    // A case the library also refuses, named by its site in describe's layer_sites, so the
    // library gives its own code and words; a form site names the entry.
    internal static Exception Site(string code, string site, string? name = null)
    {
        var request = new JsonObject { ["code"] = code, ["language"] = "csharp", ["site"] = site };
        if (name is not null) request["name"] = Json.HostText(name, "usage.name");
        return Worded(request, null);
    }

    private static unsafe Exception Worded(JsonObject request, Exception? cause)
    {
        Native.Require();
        byte[] bytes = Encoding.UTF8.GetBytes(request.ToJsonString());
        var error = default(Buffer);
        fixed (byte* data = bytes) _ = Native.Error(data, (nuint)bytes.Length, ref error);
        return From(Native.Take(ref error), null, cause);
    }

    // A result the library should never give this layer.
    internal static Exception Abi(Exception? cause = null) => Layer("usage.abi", cause);
}

internal static class Json
{
    // Host text that cannot be written as UTF-8 is refused with the library's error for code.
    internal static string HostText(string value, string code = "usage.question")
    {
        ArgumentNullException.ThrowIfNull(value);
        try { _ = Strict.GetByteCount(value); return value; }
        catch (EncoderFallbackException cause) { throw Errors.Layer(code, cause); }
    }
    internal static bool Encodable(string value)
    {
        try { _ = Strict.GetByteCount(value); return true; }
        catch (EncoderFallbackException) { return false; }
    }
    private static readonly UTF8Encoding Strict = new(false, true);
    internal static byte[] Bytes(JsonNode value) => Encoding.UTF8.GetBytes(value.ToJsonString());
    // The library's names for these enums are their members' names in lower case.
    internal static string Name<T>(T value) where T : struct, Enum => value.ToString().ToLowerInvariant();
    internal static T Parse<T>(string? name) where T : struct, Enum
    {
        foreach (T value in Enum.GetValues<T>()) if (Name(value) == name) return value;
        throw Errors.Abi();
    }
}
/// <summary>Serializes backend names as the library writes them.</summary>
public sealed class BackendConverter : JsonConverter<Backend>
{
    /// <summary>Serializes backend names as the library writes them.</summary>
    public BackendConverter() { }
    /// <inheritdoc/>
    public override Backend Read(ref Utf8JsonReader reader, Type type, JsonSerializerOptions options) => Json.Parse<Backend>(reader.GetString());
    /// <inheritdoc/>
    public override void Write(Utf8JsonWriter writer, Backend value, JsonSerializerOptions options) =>
        writer.WriteStringValue(Json.Name(value));
}
[JsonSourceGenerationOptions(PropertyNamingPolicy = JsonKnownNamingPolicy.SnakeCaseLower)]
[JsonSerializable(typeof(JsonElement))]
[JsonSerializable(typeof(Usage))]
[JsonSerializable(typeof(string))]
[JsonSerializable(typeof(Source))]
internal partial class ContractJson : JsonSerializerContext { }

internal static class Codecs
{
    // The core builds every row, so the layer reads it without checking it again.
    internal static Row<A,T> Row<A,D,T>(JsonElement value,Question<A,D> question,T item)
    {
        // A row counts spans in UTF-16; "saved", when spans differ, counts characters.
        var saved=value.TryGetProperty("saved",out var kept) ? kept : value;
        var source=value.GetProperty("source").Deserialize(ContractJson.Default.Source)!;
        var id=value.TryGetProperty("id",out var identity) ? Id(identity) : null;
        return Decode(value,saved,question.Definition,source,value.GetProperty("position").GetUInt64(),id,item,question.ConvertAnswer,identity);
    }
    private static Row<A,T> Decode<A,T>(JsonElement value,JsonElement saved,JsonObject definition,Source source,ulong position,RecordId? id,T item,Func<object?,A> convert,JsonElement rawId=default)
    {
        var function=Json.Parse<Function>(value.GetProperty("function").GetString());
        var status=value.GetProperty("status").GetString();
        JsonElement canonical=saved;
        if (!saved.TryGetProperty("position",out _))
        {
            var detached=JsonNode.Parse(saved.GetRawText())!.AsObject();
            detached["position"]=position;
            if(rawId.ValueKind!=JsonValueKind.Undefined) detached["id"]=JsonNode.Parse(rawId.GetRawText());
            detached["source"]=new JsonObject { ["question_identity"]=source.QuestionIdentity,["backend"]=Json.Name(source.Backend),["model"]=source.Model };
            if (source.Name is not null) detached["source"]!["name"]=source.Name;
            using var document=JsonDocument.Parse(detached.ToJsonString()); canonical=document.RootElement.Clone();
        }
        if (status=="failed") return new Failed<A,T>(function,position,id,source,item,Error(value.GetProperty("error"))) { Canonical=canonical.Clone() };
        Detail? detail=value.TryGetProperty("detail",out var rawDetail) ? Detail(function,rawDetail,saved.GetProperty("detail"),definition) : null;
        double? probability=value.TryGetProperty("probability",out var number) ? number.GetDouble() : null;
        if (status=="unsure") return new Unsure<A,T>(function,position,id,source,item,probability ?? throw Errors.Abi(),detail) { Canonical=canonical.Clone() };
        object? answer=function==Function.Annotate ? Annotations(value.GetProperty("answer"),saved.GetProperty("answer"),definition["questions"]!.AsObject(),source,position,id,item,rawId) : Answer(function,value.GetProperty("answer"),saved.GetProperty("answer"));
        return new Answered<A,T>(function,position,id,source,item,convert(answer),probability,detail) { Canonical=canonical.Clone() };
    }
    private static RecordId Id(JsonElement value) => value.ValueKind switch
    {
        JsonValueKind.String => new StringId(value.GetString()!),
        JsonValueKind.Number when value.TryGetInt64(out long signed) => new SignedId(signed),
        JsonValueKind.Number when value.TryGetUInt64(out ulong unsigned) => new UnsignedId(unsigned),
        _ => throw Errors.Abi()
    };
    private static RowError Error(JsonElement value) => new(value.GetProperty("code").GetString()!,value.GetProperty("message").GetString()!,value.TryGetProperty("http_status",out var status) ? status.GetInt32() : null);
    private static TextSpan Span(JsonElement value,JsonElement saved) => new(value.GetProperty("text").GetString()!,value.GetProperty("start").GetInt32(),value.GetProperty("end").GetInt32()) { SavedStart=saved.GetProperty("start").GetInt32(), SavedEnd=saved.GetProperty("end").GetInt32() };
    private static Mention Mention(JsonElement value,JsonElement saved) => new(Span(value,saved),value.GetProperty("kind").GetString()!);
    private static Entity Entity(JsonElement value,JsonElement saved) => new(Mention(value,saved),value.GetProperty("probability").GetDouble());
    private static FoundRelation Relation(JsonElement value,JsonElement saved) => new(Mention(value.GetProperty("source"),saved.GetProperty("source")),Mention(value.GetProperty("target"),saved.GetProperty("target")),value.GetProperty("relation").GetString()!,value.GetProperty("probability").GetDouble(),value.TryGetProperty("either",out var either)&&either.GetBoolean());
    private static ValueList<T> Paired<T>(JsonElement host,JsonElement saved,Func<JsonElement,JsonElement,T> read) => host.EnumerateArray().Zip(saved.EnumerateArray(),read).ToValueList();
    private static object? Answer(Function function,JsonElement value,JsonElement saved) => function switch
    {
        Function.Decide or Function.Filter => value.GetBoolean(),
        Function.Choose => value.GetString(),
        Function.Tag => value.EnumerateArray().Select(item=>item.GetString()!).ToValueList(),
        Function.Score => value.GetDouble(),
        Function.Rank => value.GetInt64(),
        Function.Find => value.ValueKind==JsonValueKind.Null ? null : Span(value,saved),
        Function.Recognize => Paired(value,saved,Entity),
        Function.Relate => Paired(value,saved,Relation),
        _ => throw Errors.Abi()
    };
    private static ValueMap<string,double> Map(JsonElement value) => value.EnumerateObject().ToValueMap(pair=>pair.Name,pair=>pair.Value.GetDouble());
    private static BoundaryTag Boundary(string name) => Enum.Parse<BoundaryTag>(name,true);
    private static Detail Detail(Function function,JsonElement value,JsonElement saved,JsonObject definition) => function switch
    {
        Function.Choose or Function.Tag => new LabelsDetail(QuestionWords(definition,function==Function.Choose ? "choices" : "labels").ToValueMap(word=>word,word=>value.GetProperty("labels").GetProperty(word).GetDouble())),
        Function.Score or Function.Rank => new LevelsDetail(value.GetProperty("levels").EnumerateArray().Select(item=>item.GetDouble()).ToValueList()),
        Function.Recognize => new RecognizeDetail(Paired(value.GetProperty("pieces"),saved.GetProperty("pieces"),(piece,canonical)=>new PieceDetail(Span(piece,canonical),piece.GetProperty("tags").EnumerateObject().ToValueMap(pair=>Boundary(pair.Name),pair=>pair.Value.GetDouble()))),Paired(value.GetProperty("names"),saved.GetProperty("names"),(name,canonical)=>new KindDetail(name.GetProperty("text").GetString()!,name.GetProperty("start").GetInt32(),name.GetProperty("end").GetInt32(),Map(name.GetProperty("kinds"))))),
        Function.Relate => new RelationDetail(Paired(value.GetProperty("names"),saved.GetProperty("names"),Entity),Paired(value.GetProperty("pairs"),saved.GetProperty("pairs"),Relation)),
        _ => throw Errors.Abi()
    };
    internal static IReadOnlyList<string> QuestionWords(JsonObject definition,string key) => definition[key]!.AsArray().Select(value=>value is JsonObject option ? option["name"]!.GetValue<string>() : value!.GetValue<string>()).ToArray();
    private static Annotations<T> Annotations<T>(JsonElement values,JsonElement saved,JsonObject definitions,Source source,ulong position,RecordId? id,T item,JsonElement rawId)
    {
        var entries=new List<KeyValuePair<string,IRow>>();
        foreach (var entry in values.EnumerateObject())
        {
            var definition=definitions[entry.Name]!.AsObject();
            var canonical=saved.GetProperty(entry.Name);
            IRow row=entry.Value.GetProperty("function").GetString() switch
            {
                "decide" => Decode(entry.Value,canonical,definition,source,position,id,item,answer=>(bool)answer!,rawId),
                "choose" => Decode(entry.Value,canonical,definition,source,position,id,item,answer=>(string)answer!,rawId),
                "tag" => Decode(entry.Value,canonical,definition,source,position,id,item,answer=>(ValueList<string>)answer!,rawId),
                "score" => Decode(entry.Value,canonical,definition,source,position,id,item,answer=>(double)answer!,rawId),
                "find" => Decode(entry.Value,canonical,definition,source,position,id,item,answer=>(TextSpan?)answer,rawId),
                "recognize" => Decode(entry.Value,canonical,definition,source,position,id,item,answer=>(ValueList<Entity>)answer!,rawId),
                "relate" => Decode(entry.Value,canonical,definition,source,position,id,item,answer=>(ValueList<FoundRelation>)answer!,rawId),
                _ => throw Errors.Abi()
            };
            entries.Add(KeyValuePair.Create(entry.Name,row));
        }
        var domains=definitions.Where(entry=>entry.Value!["function"]!.GetValue<string>() is "choose" or "tag").ToDictionary(entry=>entry.Key,entry=>QuestionWords(entry.Value!.AsObject(),entry.Value!["function"]!.GetValue<string>()=="choose" ? "choices" : "labels"));
        return new(entries,domains);
    }
}
