using System.Runtime.CompilerServices;
namespace ThinkThen;
/// <summary>Provides result value.</summary>
public sealed partial class ThinkThenClient
{
    // Run gives a filter's kept rows, then raises its one error for every failed record.
    private static async IAsyncEnumerable<T> Keep<T>(IAsyncEnumerable<Row<bool,T>> rows,[EnumeratorCancellation] CancellationToken cancellationToken)
    {
        await foreach(var row in rows.WithCancellation(cancellationToken).ConfigureAwait(false)) yield return row.Item;
    }
}
