using System.Diagnostics.CodeAnalysis;
using System.Runtime.CompilerServices;
using System.Text;
using System.Text.Json;
using System.Text.Json.Nodes;
using Microsoft.Extensions.Logging;
using Microsoft.Extensions.Logging.Abstractions;

namespace ThinkThen;

/// <summary>Runs typed questions over records and owns active calls.</summary>
public sealed partial class ThinkThenClient : IDisposable, IAsyncDisposable
{
    private readonly ClientHandle client;
    private readonly JsonSerializerOptions serializer;
    private readonly bool reflectionDefault;
    private JsonSerializerOptions? reflectionSerializer;
    private readonly ILogger<ThinkThenClient> logger;
    private readonly object lifecycle = new();
    // Open calls, held weakly so a stream the caller drops can still be collected and stopped.
    private readonly ConditionalWeakTable<GeneralCall, object?> active = new();
    private Task? disposal;
    private Usage? finalUsage;
    /// <summary>Runs typed questions over records and owns active calls.</summary>
    public unsafe ThinkThenClient(ThinkThenOptions? options = null, ILogger<ThinkThenClient>? logger = null)
    {
        options ??= new();
        this.logger = logger ?? NullLogger<ThinkThenClient>.Instance;
        serializer = new(options.Json);
        reflectionDefault = serializer.TypeInfoResolver is null;
        serializer.TypeInfoResolver ??= ContractJson.Default;
        serializer.MakeReadOnly();
        var opening = new JsonObject
        {
            ["language"] = "csharp", ["offsets"] = "utf16", ["settings"] = ThinkThenOptionsConverter.Node(options, true),
        };
        byte[] bytes = Json.Bytes(opening);
        Native.Require();
        var error = default(Buffer);
        int status;
        nint pointer;
        fixed (byte* data = bytes) status = Native.ClientOpen(data, (nuint)bytes.Length, out pointer, ref error);
        if (status != Native.Ok) throw Logged(Errors.From(Native.Take(ref error)));
        Native.BufferFree(ref error);
        client = new(pointer);
        this.logger.LogInformation("ThinkThen client opened");
    }
    private Exception Logged(Exception failure)
    {
        if (failure is ThinkThenException known) logger.LogWarning("ThinkThen operation failed: {Code}", known.Code);
        return failure;
    }
    /// <summary>Returns a copied cumulative snapshot, also available after disposal.</summary>
    public Usage Usage
    {
        get
        {
            lock (lifecycle)
            {
                if (finalUsage is not null) return finalUsage;
                // A disposal whose settled read failed kept no snapshot, as Java's close keeps none.
                if (client.IsClosed) throw Errors.Layer("usage.closed");
                return ReadUsage(false);
            }
        }
    }
    private Usage ReadUsage(bool settled)
    {
        var request = new JsonObject { ["operation"] = "usage", ["settled"] = settled };
        return GeneralCall.Report(client, Json.Bytes(request)).Deserialize(ContractJson.Default.Usage) ?? throw Errors.Abi();
    }
    /// <summary>Cancels active calls, waits for each to stop and releases the native client.</summary>
    public void Dispose() => DisposeAsync().AsTask().GetAwaiter().GetResult();
    /// <summary>Cancels active calls, waits for each to stop and releases the native client.</summary>
    public ValueTask DisposeAsync()
    {
        lock (lifecycle)
        {
            if (disposal is null)
            {
                GeneralCall[] calls = active.Select(pair => pair.Key).ToArray();
                disposal = Task.Run(() => DisposeCore(calls));
            }
            return new(disposal);
        }
    }
    private async Task DisposeCore(GeneralCall[] calls)
    {
        await Task.WhenAll(calls.Select(call => call.DisposeAsync().AsTask())).ConfigureAwait(false);
        try
        {
            Usage snapshot = ReadUsage(true);
            lock (lifecycle) { finalUsage = snapshot; client.Closing = true; client.Dispose(); }
        }
        catch { lock (lifecycle) { client.Closing = true; client.Dispose(); } throw; }
        logger.LogInformation("ThinkThen client closed");
    }
    // Open a general call on this client; closing the client stops it.
    private GeneralCall Open(byte[] request, CancellationToken token)
    {
        lock (lifecycle)
        {
            if (disposal is not null) throw Errors.Layer("usage.closed");
            token.ThrowIfCancellationRequested();
            GeneralCall call;
            try { call = GeneralCall.Open(client, request, token); }
            catch (Exception failure) { throw Logged(failure); }
            active.Add(call, null);
            return call;
        }
    }
    private void Forget(GeneralCall call) { lock (lifecycle) active.Remove(call); }
    private static byte[] AskRequest<A,D>(Question<A,D> question, string? name, bool keptAndFailed, byte[][]? records)
    {
        var request = new JsonObject { ["operation"] = "ask", ["question"] = question.Definition.DeepClone() };
        if (name is not null) request["name"] = Json.HostText(name, "usage.argument");
        // A filter gives its kept and failed rows, then one error naming every failed record.
        if (keptAndFailed) request["kept_and_failed"] = true;
        // Records already encoded as JSON values go into the request as they are.
        return records is null ? Json.Bytes(request) : Encoding.UTF8.GetBytes(request.ToJsonString()[..^1] + ",\"records\":[" + string.Join(',', records.Select(record => Encoding.UTF8.GetString(record))) + "]}");
    }
    // Encode records the caller already holds, or give null to send them one at a time when one
    // will not encode, so that record fails in its own row with its cause.
    private static byte[][]? Encoded<T>(T[] items, Func<T,byte[]> encode)
    {
        byte[][] encoded = items.Select(item => Records.Encode(item, encode, out _)).ToArray();
        return encoded.Any(record => ReferenceEquals(record, Records.Invalid)) ? null : encoded;
    }
    private async IAsyncEnumerable<Row<A,T>> Run<T,A,D>(Question<A,D> question,IAsyncEnumerable<T> records,Func<T,byte[]> encode,string? name,[EnumeratorCancellation] CancellationToken cancellationToken,bool keptAndFailed=false)
    {
        cancellationToken.ThrowIfCancellationRequested();
        ArgumentNullException.ThrowIfNull(question); ArgumentNullException.ThrowIfNull(records);
        // Records the caller already holds go in the request, so the library batches them whole;
        // records sent one at a time are a stream, whose part-filled batch goes out when input idles.
        T[]? held=(records as Held<T>)?.Items;
        byte[][]? encoded=held is null ? null : Encoded(held,encode);
        GeneralCall call=Open(AskRequest(question,name,keptAndFailed,encoded),cancellationToken);
        Source<T>? source=null;
        bool failed=false;
        // Each record sent and still needed, by position, and a filter's failed records for its error.
        var originals=new Dictionary<ulong,(T Item,Exception? Cause)>();
        var failedRecords=new Dictionary<ulong,(T Item,Exception? Cause)>();
        (ulong At,(T Item,Exception? Cause) Original) Take(JsonElement value,Dictionary<ulong,(T Item,Exception? Cause)> store)
        { ulong at=value.GetProperty("position").GetUInt64(); store.Remove(at,out var original); return (at,original); }
        Row<A,T> Pair(JsonElement value,(T Item,Exception? Cause) original)
        {
            var row=Codecs.Row(value,question,original.Item);
            if(original.Cause is not null && row is Failed<A,T> invalid)
                row=new Failed<A,T>(invalid.Function,invalid.Position,invalid.Id,invalid.Source,invalid.Item,invalid.Error with { Cause=original.Cause }) { Canonical=invalid.Canonical };
            return row;
        }
        // Drop every record the call has settled, read after each step.
        ulong settled=0;
        void Settle() { for(;settled<call.Settled;settled++) originals.Remove(settled+1); }
        ulong position=0;
        try
        {
            if(encoded is not null) foreach(T record in held!) originals.Add(++position,(record,null));
            else source=new(records,call.Token);
            while(true)
            {
                Step step;
                try { step=await call.NextAsync().ConfigureAwait(false); }
                catch(FailedException failure) when(failure.FailedRows is { Length: >0 } rows)
                {
                    failed=true;
                    throw new FailedException(rows.Select(value=>(IFailed)Pair(value,Take(value,failedRecords).Original)));
                }
                catch { failed=true; throw; }
                if(step.Status==Native.End) break;
                if(step.Status==Native.NeedsInput)
                {
                    Settle();
                    try
                    {
                        // The core asked for a record: wait for the caller's next one.
                        if(source is not null && await source.Advance().ConfigureAwait(false))
                        {
                            T record=source.Current;
                            byte[] bytes=Records.Encode(record,encode,out var cause);
                            originals.Add(++position,(record,cause));
                            call.Send(bytes);
                        }
                        else call.EndInput();
                    }
                    catch(OperationCanceledException) { failed=true; throw call.Cancelled(); }
                    catch { failed=true; throw; }
                    continue;
                }
                Row<A,T> row;
                try
                {
                    using var document=JsonDocument.Parse(step.Json);
                    // Take the row's record before the settled count frees it. A filter's failed row
                    // keeps its record for the error and is not shown.
                    var (at,original)=Take(document.RootElement,originals);
                    Settle();
                    if(keptAndFailed && document.RootElement.GetProperty("status").GetString()=="failed") { failedRecords.Add(at,original); continue; }
                    row=Pair(document.RootElement,original);
                }
                catch { failed=true; throw; }
                if(row is IFailed failedRow) logger.LogDebug("ThinkThen row failed: {Code}",failedRow.Error.Code);
                yield return row;
            }
        }
        finally
        {
            bool cancelled=call.Token.IsCancellationRequested;
            await call.DisposeAsync().ConfigureAwait(false); Forget(call); originals.Clear(); failedRecords.Clear();
            if(source is not null) await source.Finish(failed||cancelled,cancellationToken).ConfigureAwait(false);
        }
    }
    [RequiresUnreferencedCode("Provide JsonTypeInfo for records in trimmed applications.")]
    [RequiresDynamicCode("Provide JsonTypeInfo for records in AOT applications.")]
    private JsonSerializerOptions ReflectionOptions()
    {
        if (!reflectionDefault) return serializer;
        lock (lifecycle)
        {
            if (reflectionSerializer is null)
            {
                reflectionSerializer = new(serializer) { TypeInfoResolver = new System.Text.Json.Serialization.Metadata.DefaultJsonTypeInfoResolver() };
                reflectionSerializer.MakeReadOnly();
            }
            return reflectionSerializer;
        }
    }
    [RequiresUnreferencedCode("Provide JsonTypeInfo for records in trimmed applications.")]
    [RequiresDynamicCode("Provide JsonTypeInfo for records in AOT applications.")]
    private byte[] Serialize<T>(T record) => JsonSerializer.SerializeToUtf8Bytes(record, ReflectionOptions());
    [RequiresUnreferencedCode("Provide JsonTypeInfo for records in trimmed applications.")]
    [RequiresDynamicCode("Provide JsonTypeInfo for records in AOT applications.")]
    private bool SingleCollection<T>(T record)
    {
        if (record is null) return false;
        JsonSerializerOptions options = ReflectionOptions();
        Type type = typeof(T) == typeof(object) ? record.GetType() : typeof(T);
        return options.GetTypeInfo(type).Kind == System.Text.Json.Serialization.Metadata.JsonTypeInfoKind.Enumerable;
    }
    private async Task<Row<A,T>> Single<T,A,D>(Question<A,D> question,T record,Func<T,byte[]> encode,string? name,CancellationToken token,Func<T,bool> collection)
    {
        // One record has no place in the request for a collection, so the layer refuses it.
        if(record is Array || record is System.Collections.IList || record is IAsyncEnumerable<object> || record is JsonArray || record is JsonElement { ValueKind:JsonValueKind.Array } || collection(record))
            throw Errors.Layer("usage.record-kind",function:Json.Name(question.Function));
        await foreach(var row in Run(question,One(record),encode,name,token).ConfigureAwait(false))
        {
            if(row is IFailed failed) throw new FailedException([failed]);
            return row;
        }
        throw Errors.Abi();
    }
    private static IAsyncEnumerable<T> One<T>(T record) => new Held<T>([record]);
    // A collection is held; any other sequence is read lazily, one record at a time.
    private static IAsyncEnumerable<T> Input<T>(IEnumerable<T> records) => records switch
    {
        T[] array => new Held<T>(array),
        ICollection<T> collection => new Held<T>([.. collection]),
        IReadOnlyCollection<T> collection => new Held<T>([.. collection]),
        _ => Lazy(records),
    };
    private static async IAsyncEnumerable<T> Lazy<T>(IEnumerable<T> records)
    { foreach(var record in records) yield return record; await Task.CompletedTask; }
}

// One record as the library reads it: a string is text, null is missing, anything else is JSON.
internal static class Records
{
    // Bytes that are not UTF-8: the library fails such a record in its own row.
    internal static readonly byte[] Invalid = [0xff];
    private static readonly byte[] Missing = "null"u8.ToArray();
    internal static byte[] Encode<T>(T record,Func<T,byte[]> encode,out Exception? cause)
    {
        cause=null;
        switch(record)
        {
            case null: return Missing;
            case JsonElement { ValueKind:JsonValueKind.Null or JsonValueKind.Undefined }: return Missing;
            case string text: return Text(text);
            case JsonElement { ValueKind:JsonValueKind.String } element: return Text(element.GetString()!);
        }
        try { return encode(record); }
        catch(Exception error) when(error is JsonException or NotSupportedException) { cause=error; return Invalid; }
    }
    private static byte[] Text(string text) =>
        Json.Encodable(text) ? JsonSerializer.SerializeToUtf8Bytes(text,ContractJson.Default.String) : Invalid;
}

// Records the caller already holds, which go in the request rather than one at a time.
internal sealed class Held<T>(T[] items) : IAsyncEnumerable<T>
{
    internal T[] Items => items;
    public async IAsyncEnumerator<T> GetAsyncEnumerator(CancellationToken cancellationToken = default)
    { foreach (T item in items) yield return item; await Task.CompletedTask; }
}
