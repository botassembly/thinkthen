using System.Reflection;
using System.Text.Json;
namespace ThinkThen;
internal static class Domain
{
    internal static string Word(object value) => value is Enum ? JsonNamingPolicy.SnakeCaseLower.ConvertName(value.ToString()!).Replace('_',' ') : (string)value;
    internal static string Member<T>(T value) where T:struct,Enum => Enum.IsDefined(value) ? Word(value) :
        throw new ArgumentException("Enum domains must contain named members.",nameof(value));
    internal static IReadOnlyDictionary<string,string>? Descriptions<T>(IReadOnlyDictionary<T,string>? values) where T:struct,Enum =>
        values?.ToDictionary(pair=>Member(pair.Key),pair=>pair.Value,StringComparer.Ordinal);
}
internal static class Domain<T> where T:struct,Enum
{
    // The enum's members in declaration order: reflection keeps metadata order, where
    // Enum.GetValues sorts by value.
    internal static readonly T[] Members = typeof(T).GetFields(BindingFlags.Public | BindingFlags.Static)
        .Select(field => (T)field.GetValue(null)!).ToArray();
    // The enum's words in declaration order, as a saved question must hold them.
    internal static readonly string[] Words = Members.Select(member => Domain.Word(member)).ToArray();
    internal static T Read(string word)
    {
        foreach (var member in Members) if (Domain.Word(member)==word) return member;
        throw Errors.Site("usage.question", "answer_label");
    }
    // A question written from the enum holds every member in declaration order, so C# can
    // select it back as the enum; the library words the refusal.
    internal static string[] Exact(IReadOnlyList<T> values)
    {
        ArgumentNullException.ThrowIfNull(values);
        // A value with no named member is the caller's argument mistake, refused first.
        foreach (var value in values) _ = Domain.Member(value);
        if (!values.SequenceEqual(Members)) throw Errors.Site("usage.question", "saved_domain");
        return Words;
    }
}
// A row's text as the library prints it, from the row's saved JSON.
internal static class ResultText
{
    internal static unsafe string Print(IRowValue row)
    {
        using var saved=new MemoryStream();
        using(var writer=new Utf8JsonWriter(saved)) { if(row.Canonical.ValueKind!=JsonValueKind.Undefined) row.Canonical.WriteTo(writer); else RowJson.Write(writer,row); }
        Native.Require();
        var text=default(Buffer); var error=default(Buffer);
        fixed(byte* data=saved.GetBuffer()) { if(Native.RowString(data,(nuint)saved.Length,ref text,ref error)!=Native.Ok) throw Errors.From(Native.Take(ref error)); }
        return System.Text.Encoding.UTF8.GetString(Native.Take(ref text));
    }
}

// Native question names are ordered by UTF-8 bytes, which differs from UTF-16 ordinal order.
internal static class QuestionNameOrder
{
    internal static IComparer<string> Instance { get; } = Comparer<string>.Create((left,right)=>
        System.Text.Encoding.UTF8.GetBytes(left).AsSpan().SequenceCompareTo(System.Text.Encoding.UTF8.GetBytes(right)));
}
