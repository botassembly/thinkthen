using System.Text;
using System.Text.Json;
using System.Text.Json.Nodes;
namespace ThinkThen;
/// <summary>An immutable, admitted question with a typed answer.</summary>
public abstract class Question<TAnswer,TDetail>
{
    // A question selected from a toolbox the library already admitted is not admitted again.
    internal Question(JsonObject definition, bool admitted = false)
    { Definition = (JsonObject)definition.DeepClone(); if (!admitted) Admission.Admit(Definition); }
    internal virtual TAnswer ConvertAnswer(object? value) => (TAnswer)value!;
    internal JsonObject Definition { get; }
    /// <summary>Identifies one of the ten question functions.</summary>
    public Function Function => Json.Parse<Function>(Definition["function"]!.GetValue<string>());
    private protected abstract void Closed();
}
internal static class Admission
{
    internal static T Required<T>(T? value) where T : class =>
        value ?? throw new ArgumentNullException(nameof(value));
    internal static JsonObject Named<T>(IReadOnlyDictionary<string, T> questions) where T : ToolboxQuestion =>
        new(Required(questions).Select(pair => KeyValuePair.Create<string, JsonNode?>(
            Json.HostText(pair.Key), Required(pair.Value).Definition.DeepClone())));
    // The library admits the question, or refuses it with its own error. A request with no
    // client names C#, so the library's hints name C#'s functions.
    internal static void Admit(JsonObject value) =>
        _ = GeneralCall.Report(null, Json.Bytes(new JsonObject { ["operation"] = "question", ["language"] = "csharp", ["question"] = value.DeepClone() }));
    internal static JsonObject Build(Function function, string? text, JsonNode? domain, string? domainKey,
        Pointer? field = null, Threshold? threshold = null, int? top = null, string? yesMeans = null, string? noMeans = null, IReadOnlyDictionary<string, string>? descriptions = null)
    {
        JsonObject value = new() { ["function"] = Json.Name(function) };
        if (text is not null) value["question"] = Json.HostText(text);
        if (yesMeans is not null) value["yes_means"] = Json.HostText(yesMeans);
        if (noMeans is not null) value["no_means"] = Json.HostText(noMeans);
        if (domain is JsonArray options && descriptions is not null)
        {
            var remaining = new JsonObject(descriptions.Select(pair => KeyValuePair.Create<string, JsonNode?>(
                Json.HostText(pair.Key), JsonValue.Create(Json.HostText(pair.Value)))));
            for (int index = 0; index < options.Count; index++)
            {
                string name = options[index]!.GetValue<string>();
                if (!remaining.TryGetPropertyValue(name, out JsonNode? description)) continue;
                options[index] = new JsonObject { ["name"] = name, ["description"] = description?.DeepClone() };
                remaining.Remove(name);
            }
            // Preserve entries with no canonical option for shared unknown-field admission.
            if (remaining.Count > 0) value["descriptions"] = remaining;
        }
        if (domainKey is not null) value[domainKey] = domain;
        if (field is not null) value["field"] = field.Value;
        if (threshold is not null)
        {
            using var stream = new MemoryStream();
            using (var writer = new Utf8JsonWriter(stream)) threshold.Write(writer);
            value["threshold"] = JsonNode.Parse(stream.ToArray());
        }
        if (top is not null) value["top"] = top.Value;
        return value;
    }
    internal static JsonArray Strings(IReadOnlyList<string> values) =>
        new(Required(values).Select(value => (JsonNode?)JsonValue.Create(Json.HostText(value))).ToArray());
    internal static JsonArray Rules(IReadOnlyList<RelationRule> values) => new(Required(values).Select(rule => Rule(Required(rule))).ToArray());
    private static JsonNode Rule(RelationRule rule) => new JsonObject
    { ["source"] = Json.HostText(rule.Source), ["target"] = Json.HostText(rule.Target), ["relation"] = Json.HostText(rule.Relation),
      ["reads"] = rule.Reads is null ? null : Json.HostText(rule.Reads), ["either"] = rule.Either };
}
/// <summary>An immutable, admitted decide question.</summary>
public sealed class DecideQuestion : Question<bool,NoDetail>
{
    private DecideQuestion(JsonObject definition, bool admitted = false) : base(definition, admitted) { }
    private protected override void Closed() { }
    internal static DecideQuestion Selected(JsonObject value) => new(value, true);
    /// <summary>Admits a question definition through the shared engine.</summary>
    public static DecideQuestion Create(string question, DecideOptions? options = null, CancellationToken cancellationToken = default)
    {
        cancellationToken.ThrowIfCancellationRequested();
        ArgumentNullException.ThrowIfNull(question);
        return new(Admission.Build(Function.Decide, question, null, null, options?.Field, options?.Threshold, null, options?.YesMeans, options?.NoMeans));
    }
    /// <summary>Gets the question text.</summary>
    public string Text => Definition["question"]!.GetValue<string>();
}
/// <summary>An immutable, admitted choose question.</summary>
public sealed class ChooseQuestion : Question<string,LabelsDetail>
{
    /// <summary>Provides Create.</summary>
    public static ChooseQuestion<T> Create<T>(string question,IReadOnlyList<T> choices,ChooseOptions<T>? options=null,CancellationToken cancellationToken=default) where T:struct,Enum
    {
        cancellationToken.ThrowIfCancellationRequested();
        // Undefined members, in the choices or the descriptions, are argument mistakes refused before the order check.
        var descriptions=Domain.Descriptions(options?.Descriptions);
        var words=Domain<T>.Exact(choices);
        return new(Admission.Build(Function.Choose,question,Admission.Strings(words),"choices",options?.Field,options?.Threshold,null,descriptions:descriptions));
    }

    private ChooseQuestion(JsonObject definition, bool admitted = false) : base(definition, admitted) { }
    private protected override void Closed() { }
    internal static ChooseQuestion Selected(JsonObject value) => new(value, true);
    /// <summary>Admits a question definition through the shared engine.</summary>
    public static ChooseQuestion Create(string question, IReadOnlyList<string> choices, ChooseOptions? options = null, CancellationToken cancellationToken = default)
    {
        cancellationToken.ThrowIfCancellationRequested();
        ArgumentNullException.ThrowIfNull(question);
        return new(Admission.Build(Function.Choose, question, Admission.Strings(choices), "choices", options?.Field, options?.Threshold, null, descriptions: options?.Descriptions));
    }
    /// <summary>Gets the question text.</summary>
    public string Text => Definition["question"]!.GetValue<string>();
    /// <summary>Gets choice names in the question's order.</summary>
    public ValueList<string> Choices => Definition["choices"]!.AsArray().Select(value => value is JsonObject option ? option["name"]!.GetValue<string>() : value!.GetValue<string>()).ToValueList();
}
/// <summary>An immutable, admitted tag question.</summary>
public sealed class TagQuestion : Question<ValueList<string>,LabelsDetail>
{
    /// <summary>Provides Create.</summary>
    public static TagQuestion<T> Create<T>(string question,IReadOnlyList<T> labels,TagOptions<T>? options=null,CancellationToken cancellationToken=default) where T:struct,Enum
    {
        cancellationToken.ThrowIfCancellationRequested();
        var words=labels.Select(Domain.Member).ToArray();
        return new(Admission.Build(Function.Tag,question,Admission.Strings(words),"labels",options?.Field,options?.Threshold,null,descriptions:Domain.Descriptions(options?.Descriptions)));
    }

    private TagQuestion(JsonObject definition, bool admitted = false) : base(definition, admitted) { }
    private protected override void Closed() { }
    internal static TagQuestion Selected(JsonObject value) => new(value, true);
    /// <summary>Admits a question definition through the shared engine.</summary>
    public static TagQuestion Create(string question, IReadOnlyList<string> labels, TagOptions? options = null, CancellationToken cancellationToken = default)
    {
        cancellationToken.ThrowIfCancellationRequested();
        ArgumentNullException.ThrowIfNull(question);
        return new(Admission.Build(Function.Tag, question, Admission.Strings(labels), "labels", options?.Field, options?.Threshold, null, descriptions: options?.Descriptions));
    }
    /// <summary>Gets the question text.</summary>
    public string Text => Definition["question"]!.GetValue<string>();
    /// <summary>Gets label names in the question's order.</summary>
    public ValueList<string> Labels => Definition["labels"]!.AsArray().Select(value => value is JsonObject option ? option["name"]!.GetValue<string>() : value!.GetValue<string>()).ToValueList();
}
/// <summary>An immutable, admitted score question.</summary>
public sealed class ScoreQuestion : Question<double,LevelsDetail>
{
    /// <summary>Provides Create.</summary>
    public static ScoreQuestion Create<T>(string question,IReadOnlyList<T> levels,ScoreOptions<T>? options=null,CancellationToken cancellationToken=default) where T:struct,Enum
    {
        cancellationToken.ThrowIfCancellationRequested();
        var words=levels.Select(Domain.Member).ToArray();
        return new(Admission.Build(Function.Score,question,Admission.Strings(words),"levels",options?.Field,null,null,descriptions:Domain.Descriptions(options?.Descriptions)));
    }

    private ScoreQuestion(JsonObject definition, bool admitted = false) : base(definition, admitted) { }
    private protected override void Closed() { }
    internal static ScoreQuestion Selected(JsonObject value) => new(value, true);
    /// <summary>Admits a question definition through the shared engine.</summary>
    public static ScoreQuestion Create(string question, IReadOnlyList<string> levels, ScoreOptions? options = null, CancellationToken cancellationToken = default)
    {
        cancellationToken.ThrowIfCancellationRequested();
        ArgumentNullException.ThrowIfNull(question);
        return new(Admission.Build(Function.Score, question, Admission.Strings(levels), "levels", options?.Field, null, null, descriptions: options?.Descriptions));
    }
    /// <summary>Gets the question text.</summary>
    public string Text => Definition["question"]!.GetValue<string>();
    /// <summary>Gets level names in the question's order.</summary>
    public ValueList<string> Levels => Definition["levels"]!.AsArray().Select(value => value is JsonObject option ? option["name"]!.GetValue<string>() : value!.GetValue<string>()).ToValueList();
}
/// <summary>An immutable, admitted filter question.</summary>
public sealed class FilterQuestion : Question<bool,NoDetail>
{
    private FilterQuestion(JsonObject definition, bool admitted = false) : base(definition, admitted) { }
    private protected override void Closed() { }
    internal static FilterQuestion Selected(JsonObject value) => new(value, true);
    /// <summary>Admits a question definition through the shared engine.</summary>
    public static FilterQuestion Create(string question, FilterOptions? options = null, CancellationToken cancellationToken = default)
    {
        cancellationToken.ThrowIfCancellationRequested();
        ArgumentNullException.ThrowIfNull(question);
        return new(Admission.Build(Function.Filter, question, null, null, options?.Field, options?.Threshold, null, options?.YesMeans, options?.NoMeans));
    }
    /// <summary>Gets the question text.</summary>
    public string Text => Definition["question"]!.GetValue<string>();
}
/// <summary>An immutable, admitted rank question.</summary>
public sealed class RankQuestion : Question<long,LevelsDetail>
{
    /// <summary>Provides Create.</summary>
    public static RankQuestion Create<T>(string question,IReadOnlyList<T> levels,RankOptions<T>? options=null,CancellationToken cancellationToken=default) where T:struct,Enum
    {
        cancellationToken.ThrowIfCancellationRequested();
        var words=levels.Select(Domain.Member).ToArray();
        return new(Admission.Build(Function.Rank,question,Admission.Strings(words),"levels",options?.Field,null,options?.Top,descriptions:Domain.Descriptions(options?.Descriptions)));
    }

    private RankQuestion(JsonObject definition, bool admitted = false) : base(definition, admitted) { }
    private protected override void Closed() { }
    internal static RankQuestion Selected(JsonObject value) => new(value, true);
    /// <summary>Admits a question definition through the shared engine.</summary>
    public static RankQuestion Create(string question, IReadOnlyList<string> levels, RankOptions? options = null, CancellationToken cancellationToken = default)
    {
        cancellationToken.ThrowIfCancellationRequested();
        ArgumentNullException.ThrowIfNull(question);
        return new(Admission.Build(Function.Rank, question, Admission.Strings(levels), "levels", options?.Field, null, options?.Top, descriptions: options?.Descriptions));
    }
    /// <summary>Gets the question text.</summary>
    public string Text => Definition["question"]!.GetValue<string>();
    /// <summary>Gets level names in the question's order.</summary>
    public ValueList<string> Levels => Definition["levels"]!.AsArray().Select(value => value is JsonObject option ? option["name"]!.GetValue<string>() : value!.GetValue<string>()).ToValueList();
}
/// <summary>An immutable, admitted find question.</summary>
public sealed class FindQuestion : Question<TextSpan?,NoDetail>
{
    private FindQuestion(JsonObject definition, bool admitted = false) : base(definition, admitted) { }
    private protected override void Closed() { }
    internal static FindQuestion Selected(JsonObject value) => new(value, true);
    /// <summary>Admits a question definition through the shared engine.</summary>
    public static FindQuestion Create(string question, FindOptions? options = null, CancellationToken cancellationToken = default)
    {
        cancellationToken.ThrowIfCancellationRequested();
        ArgumentNullException.ThrowIfNull(question);
        return new(Admission.Build(Function.Find, question, null, null, options?.Field, options?.Threshold, null));
    }
    /// <summary>Gets the question text.</summary>
    public string Text => Definition["question"]!.GetValue<string>();
}
/// <summary>An immutable, admitted recognize question.</summary>
public sealed class RecognizeQuestion : Question<ValueList<Entity>,RecognizeDetail>
{
    private RecognizeQuestion(JsonObject definition, bool admitted = false) : base(definition, admitted) { }
    private protected override void Closed() { }
    internal static RecognizeQuestion Selected(JsonObject value) => new(value, true);
    /// <summary>Admits a question definition through the shared engine.</summary>
    public static RecognizeQuestion Create(IReadOnlyList<string> kinds, RecognizeOptions? options = null, CancellationToken cancellationToken = default)
    {
        cancellationToken.ThrowIfCancellationRequested();
        return new(Admission.Build(Function.Recognize, null, Admission.Strings(kinds), "kinds", options?.Field, options?.Threshold, null));
    }
    /// <summary>Gets the requested recognized kinds in question order.</summary>
    public ValueList<string> Kinds => Definition["kinds"]!.AsArray().Select(value => value is JsonObject option ? option["name"]!.GetValue<string>() : value!.GetValue<string>()).ToValueList();
}
/// <summary>An immutable, admitted relate question.</summary>
public sealed class RelateQuestion : Question<ValueList<FoundRelation>,RelationDetail>
{
    private RelateQuestion(JsonObject definition, bool admitted = false) : base(definition, admitted) { }
    private protected override void Closed() { }
    internal static RelateQuestion Selected(JsonObject value) => new(value, true);
    /// <summary>Admits a question definition through the shared engine.</summary>
    public static RelateQuestion Create(IReadOnlyList<RelationRule> rules, RelateOptions? options = null, CancellationToken cancellationToken = default)
    {
        cancellationToken.ThrowIfCancellationRequested();
        return new(Admission.Build(Function.Relate, null, Admission.Rules(rules), "rules", options?.Field, options?.Threshold, null));
    }
}
/// <summary>An immutable, admitted annotate question.</summary>
public sealed class AnnotateQuestion : Question<object,NoDetail>
{
    private AnnotateQuestion(JsonObject definition, bool admitted = false) : base(definition, admitted) { }
    private protected override void Closed() { }
    internal static AnnotateQuestion Selected(JsonObject value) => new(value, true);
    /// <summary>Admits a question definition through the shared engine.</summary>
    public static AnnotateQuestion Create(AnnotationQuestions questions, AnnotateOptions? options = null, CancellationToken cancellationToken = default)
    {
        cancellationToken.ThrowIfCancellationRequested();
        return new(Admission.Build(Function.Annotate, null, Admission.Required(questions).Definition.DeepClone(), "questions", options?.Field, null, null));
    }
}
/// <summary>An immutable collection of named, admitted questions.</summary>
public sealed class Toolbox
{
    internal JsonObject Definition { get; }
    private readonly string json;
    private Toolbox(JsonObject definition, string json) { Definition = definition; this.json=json; }
    /// <summary>Admits bare named question definitions.</summary>
    public static Toolbox Parse(string json, CancellationToken cancellationToken = default)
    {
        cancellationToken.ThrowIfCancellationRequested();
        JsonNode? questions;
        // The request holds the questions as JSON, so text that is not JSON has no place in it.
        try { questions = JsonNode.Parse(Json.HostText(json)); }
        catch (JsonException cause) { throw Errors.Layer("usage.question", cause); }
        return Admit(new JsonObject { ["operation"] = "toolbox", ["questions"] = questions });
    }
    /// <summary>Loads a saved toolbox JSON value.</summary>
    public static Toolbox FromJson(string json, CancellationToken cancellationToken = default)
    {
        cancellationToken.ThrowIfCancellationRequested();
        return Admit(new JsonObject { ["operation"] = "toolbox", ["saved"] = Json.HostText(json) });
    }
    private static Toolbox Admit(JsonObject request)
    {
        request["language"] = "csharp";
        var saved = GeneralCall.Report(null, Json.Bytes(request));
        return new(JsonNode.Parse(saved.GetProperty("questions").GetRawText())!.AsObject(), saved.GetProperty("saved").GetString()!);
    }
    /// <summary>Loads a saved toolbox from a UTF-8 file.</summary>
    public static Toolbox Load(string path) => FromJson(File.ReadAllText(path));
    /// <summary>Returns the saved toolbox JSON value.</summary>
    public string ToJson() => json;
    // The library selects the question, so a missing name, another function or another enum
    // is refused in its words, as in every language.
    internal JsonObject Select(string name, Function function, IReadOnlyList<string>? labels = null)
    {
        var select = new JsonObject { ["name"] = Json.HostText(name, "usage.name"), ["function"] = Json.Name(function) };
        if (labels is not null) select["labels"] = new JsonArray(labels.Select(word => (JsonNode)word).ToArray());
        var selected = GeneralCall.Report(null, Json.Bytes(new JsonObject { ["operation"] = "toolbox", ["language"] = "csharp", ["saved"] = json, ["select"] = select }));
        return JsonNode.Parse(selected.GetProperty("questions").GetProperty(name).GetRawText())!.AsObject();
    }
    /// <summary>Selects the named decide question.</summary>
    public DecideQuestion Decide(string name) => DecideQuestion.Selected(Select(name, Function.Decide));
    /// <summary>Selects the named choose question.</summary>
    public ChooseQuestion Choose(string name) => ChooseQuestion.Selected(Select(name, Function.Choose));
    /// <summary>Selects the named tag question.</summary>
    public TagQuestion Tag(string name) => TagQuestion.Selected(Select(name, Function.Tag));
    /// <summary>Selects the named score question.</summary>
    public ScoreQuestion Score(string name) => ScoreQuestion.Selected(Select(name, Function.Score));
    /// <summary>Selects the named filter question.</summary>
    public FilterQuestion Filter(string name) => FilterQuestion.Selected(Select(name, Function.Filter));
    /// <summary>Selects the named rank question.</summary>
    public RankQuestion Rank(string name) => RankQuestion.Selected(Select(name, Function.Rank));
    /// <summary>Selects the named find question.</summary>
    public FindQuestion Find(string name) => FindQuestion.Selected(Select(name, Function.Find));
    /// <summary>Selects the named recognize question.</summary>
    public RecognizeQuestion Recognize(string name) => RecognizeQuestion.Selected(Select(name, Function.Recognize));
    /// <summary>Selects the named relate question.</summary>
    public RelateQuestion Relate(string name) => RelateQuestion.Selected(Select(name, Function.Relate));
    /// <summary>Provides Choose.</summary>
    public ChooseQuestion<T> Choose<T>(string name) where T:struct,Enum => new(Select(name,Function.Choose,Domain<T>.Words),true);
    /// <summary>Provides Tag.</summary>
    public TagQuestion<T> Tag<T>(string name) where T:struct,Enum => new(Select(name,Function.Tag,Domain<T>.Words),true);
    /// <summary>Provides Score.</summary>
    public ScoreQuestion Score<T>(string name) where T:struct,Enum => ScoreQuestion.Selected(Select(name,Function.Score,Domain<T>.Words));
    /// <summary>Provides Rank.</summary>
    public RankQuestion Rank<T>(string name) where T:struct,Enum => RankQuestion.Selected(Select(name,Function.Rank,Domain<T>.Words));
    /// <summary>Admits a question definition through the shared engine.</summary>
    public static Toolbox Create(IReadOnlyDictionary<string, ToolboxQuestion> questions) =>
        Admit(new JsonObject { ["operation"] = "toolbox", ["questions"] = Admission.Named(questions) });
}
/// <summary>A question definition stored in a toolbox.</summary>
public abstract record ToolboxQuestion
{
    internal ToolboxQuestion(JsonObject definition) => Definition = definition;
    internal JsonObject Definition { get; }
    private protected abstract void Closed();
    /// <summary>A saved filter definition, which cannot be included in a form.</summary>
    public sealed record Filter : ToolboxQuestion
    {
        /// <summary>Snapshots an admitted filter question.</summary>
        public Filter(FilterQuestion question):base(Admission.Required(question).Definition){}
        private protected override void Closed(){}
    }
    /// <summary>A typed rank question definition.</summary>
    public sealed record Rank : ToolboxQuestion
    {
        /// <summary>Creates an annotation question definition from the supplied admitted question.</summary>
        public Rank(RankQuestion question) : base(Admission.Required(question).Definition) { }
        private protected override void Closed() { }
    }
}
/// <summary>A question definition included in an annotation form.</summary>
public abstract record AnnotationQuestion : ToolboxQuestion
{
    internal AnnotationQuestion(JsonObject definition) : base(definition) { }
    /// <summary>A typed decide question definition.</summary>
    public sealed record Decide : AnnotationQuestion
    {
        /// <summary>Include the supplied decide question in an annotation form.</summary>
        public Decide(DecideQuestion question) : base(Admission.Required(question).Definition) { }
        private protected override void Closed() { }
    }
    /// <summary>A typed choose question definition.</summary>
    public sealed record Choose : AnnotationQuestion
    {
        /// <summary>Include the supplied choose question in an annotation form.</summary>
        public Choose(ChooseQuestion question) : base(Admission.Required(question).Definition) { }
        private protected override void Closed() { }
    }
    /// <summary>A typed tag question definition.</summary>
    public sealed record Tag : AnnotationQuestion
    {
        /// <summary>Include the supplied tag question in an annotation form.</summary>
        public Tag(TagQuestion question) : base(Admission.Required(question).Definition) { }
        private protected override void Closed() { }
    }
    /// <summary>A typed score question definition.</summary>
    public sealed record Score : AnnotationQuestion
    {
        /// <summary>Include the supplied score question in an annotation form.</summary>
        public Score(ScoreQuestion question) : base(Admission.Required(question).Definition) { }
        private protected override void Closed() { }
    }
    /// <summary>A typed find question definition.</summary>
    public sealed record Find : AnnotationQuestion
    {
        /// <summary>Include the supplied find question in an annotation form.</summary>
        public Find(FindQuestion question) : base(Admission.Required(question).Definition) { }
        private protected override void Closed() { }
    }
    /// <summary>A typed recognize question definition.</summary>
    public sealed record Recognize : AnnotationQuestion
    {
        /// <summary>Include the supplied recognize question in an annotation form.</summary>
        public Recognize(RecognizeQuestion question) : base(Admission.Required(question).Definition) { }
        private protected override void Closed() { }
    }
    /// <summary>A typed relate question definition.</summary>
    public sealed record Relate : AnnotationQuestion
    {
        /// <summary>Include the supplied relate question in an annotation form.</summary>
        public Relate(RelateQuestion question) : base(Admission.Required(question).Definition) { }
        private protected override void Closed() { }
    }
}
/// <summary>A form of named annotation questions. Finish adding entries before passing the form to a client.</summary>
public sealed class AnnotationQuestions : IEnumerable<string>
{
    private readonly JsonObject definition=new();
    private bool frozen;
    internal JsonObject Definition { get { frozen=true; return (JsonObject)definition.DeepClone(); } }
    /// <summary>Provides AnnotationQuestions.</summary>
    public AnnotationQuestions() {}
    private AnnotationQuestions(JsonObject value)
    {
        definition=(JsonObject)value.DeepClone();
        Admission.Admit(Admission.Build(Function.Annotate,null,definition.DeepClone(),"questions"));
    }
    /// <summary>Provides Count.</summary>
    public int Count => definition.Count;
    private AnnotationQuestions AddDefinition(string name,JsonObject question)
    {
        if(frozen) throw new InvalidOperationException("Add questions before using the form.");
        definition.Add(Json.HostText(name),question.DeepClone()); return this;
    }
    /// <summary>Provides Add.</summary>
    public AnnotationQuestions Add(string name,AnnotationQuestion question) => AddDefinition(name,question.Definition);
    /// <summary>Provides Add.</summary>
    public AnnotationQuestions Add(string name,DecideQuestion question) => AddDefinition(name,question.Definition);
    /// <summary>Provides Add.</summary>
    public AnnotationQuestions Add(string name,ChooseQuestion question) => AddDefinition(name,question.Definition);
    /// <summary>Provides Add.</summary>
    public AnnotationQuestions Add<T>(string name,ChooseQuestion<T> question) where T:struct,Enum => AddDefinition(name,question.Definition);
    /// <summary>Provides Add.</summary>
    public AnnotationQuestions Add(string name,TagQuestion question) => AddDefinition(name,question.Definition);
    /// <summary>Provides Add.</summary>
    public AnnotationQuestions Add<T>(string name,TagQuestion<T> question) where T:struct,Enum => AddDefinition(name,question.Definition);
    /// <summary>Provides Add.</summary>
    public AnnotationQuestions Add(string name,ScoreQuestion question) => AddDefinition(name,question.Definition);
    /// <summary>Provides Add.</summary>
    public AnnotationQuestions Add(string name,FindQuestion question) => AddDefinition(name,question.Definition);
    /// <summary>Provides Add.</summary>
    public AnnotationQuestions Add(string name,RecognizeQuestion question) => AddDefinition(name,question.Definition);
    /// <summary>Provides Add.</summary>
    public AnnotationQuestions Add(string name,RelateQuestion question) => AddDefinition(name,question.Definition);
    /// <summary>Provides GetEnumerator.</summary>
    public IEnumerator<string> GetEnumerator() => definition.Select(pair=>pair.Key).GetEnumerator();
    System.Collections.IEnumerator System.Collections.IEnumerable.GetEnumerator()=>GetEnumerator();
    /// <summary>Provides Create.</summary>
    public static AnnotationQuestions Create(IReadOnlyDictionary<string,AnnotationQuestion> questions)=>new(Admission.Named(questions));
    /// <summary>Provides Parse.</summary>
    public static AnnotationQuestions Parse(string json,CancellationToken cancellationToken=default)
    { var toolbox=Toolbox.Parse(json,cancellationToken); return new(toolbox.Definition); }
}

/// <summary>A choose question whose answer is an enum member.</summary>
public sealed class ChooseQuestion<T> : Question<T,LabelsDetail> where T:struct,Enum
{
    // The words are the enum's: Create writes them from its members, and a toolbox selection is checked by the library.
    internal ChooseQuestion(JsonObject definition,bool admitted=false):base(definition,admitted) { }
    private protected override void Closed(){}
    internal override T ConvertAnswer(object? value)=>Domain<T>.Read((string)value!);
}
/// <summary>A tag question whose answers are enum members.</summary>
public sealed class TagQuestion<T> : Question<ValueList<T>,LabelsDetail> where T:struct,Enum
{
    internal TagQuestion(JsonObject definition,bool admitted=false):base(definition,admitted) { }
    private protected override void Closed(){}
    internal override ValueList<T> ConvertAnswer(object? value)=>new(((ValueList<string>)value!).Select(Domain<T>.Read));
}
internal sealed class TypedAnnotateQuestion<T> : Question<Annotations<T>,NoDetail>
{
    internal TypedAnnotateQuestion(JsonObject definition):base(definition){}
    private protected override void Closed(){}
}
