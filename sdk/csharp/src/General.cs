using System.Runtime.CompilerServices;
using System.Text.Json;
using System.Text.Json.Nodes;

namespace ThinkThen;

public sealed partial class ThinkThenClient
{
    /// <summary>
    /// Runs any operation the library offers, from a request such as
    /// <c>{"operation": "describe"}</c> or <c>{"operation": "ask", "question": ..., "records": [...]}</c>,
    /// and gives each result as the library's JSON. Records go in the request. Each read waits on
    /// this thread; cancelling the token stops the call, and disposing the enumerator closes it.
    /// </summary>
    public IEnumerable<JsonElement> Call(JsonObject request, CancellationToken cancellationToken = default)
    {
        ArgumentNullException.ThrowIfNull(request);
        byte[] bytes = Json.Bytes(request);
        return Results(this, bytes, cancellationToken);
        static IEnumerable<JsonElement> Results(ThinkThenClient owner, byte[] bytes, CancellationToken token)
        {
            GeneralCall call = owner.Open(bytes, token);
            try
            {
                while (true)
                {
                    Step step = call.Next();
                    if (step.Status != Native.Ok)
                    {
                        if (step.Status == Native.NeedsInput) { call.EndInput(); continue; }
                        yield break;
                    }
                    yield return Parse(step.Json);
                }
            }
            finally { call.Dispose(); owner.Forget(call); }
        }
    }

    /// <summary>
    /// Runs any operation the library offers, as <see cref="Call"/> does, without holding the
    /// caller's thread while the library works. Cancelling the token stops the call.
    /// </summary>
    public IAsyncEnumerable<JsonElement> CallAsync(JsonObject request, CancellationToken cancellationToken = default)
    {
        ArgumentNullException.ThrowIfNull(request);
        return Results(Json.Bytes(request), cancellationToken);
    }

    private async IAsyncEnumerable<JsonElement> Results(byte[] request, [EnumeratorCancellation] CancellationToken cancellationToken)
    {
        GeneralCall call = Open(request, cancellationToken);
        try
        {
            while (true)
            {
                Step step = await call.NextAsync().ConfigureAwait(false);
                if (step.Status != Native.Ok)
                {
                    if (step.Status == Native.NeedsInput) { call.EndInput(); continue; }
                    yield break;
                }
                yield return Parse(step.Json);
            }
        }
        finally { await call.DisposeAsync().ConfigureAwait(false); Forget(call); }
    }

    private static JsonElement Parse(byte[] json)
    {
        using var document = JsonDocument.Parse(json);
        return document.RootElement.Clone();
    }
}
