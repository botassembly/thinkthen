package dev.thinkthen;

import dev.thinkthen.internal.GeneralClient;
import dev.thinkthen.internal.NativeError;

/**
 * Saved, reusable typed questions admitted by the shared engine.
 */
public final class Toolbox {
    private final java.util.Map<String,Question<?,?>> entries;
    private final String json;
    /** A toolbox operation's result: each question as the library admitted it, and the saved text. */
    private Toolbox(com.fasterxml.jackson.databind.JsonNode admitted, java.util.@org.jspecify.annotations.Nullable Map<String,Question<?,?>> originals) {
        var entries = new java.util.LinkedHashMap<String,Question<?,?>>();
        if (originals == null) admitted.path("questions").properties().forEach(entry -> {
            var value = Questions.decode(entry.getValue());
            if (value != null) entries.put(entry.getKey(),value);
        });
        this.entries = Values.orderedMap(originals == null ? entries : originals);
        this.json = admitted.path("saved").asText();
    }
    /** Run the toolbox operation with one member, saved text or named questions. */
    private static com.fasterxml.jackson.databind.JsonNode admit(String member, com.fasterxml.jackson.databind.JsonNode value) {
        var request = Values.JSON.createObjectNode();
        request.put("operation","toolbox");
        request.set(member,value);
        return report(request);
    }
    private static com.fasterxml.jackson.databind.JsonNode report(com.fasterxml.jackson.databind.node.ObjectNode request) {
        // Naming Java lets the library word a refusal's hint with Java's methods.
        request.put("language",Values.LANGUAGE);
        try { return Values.parse(GeneralClient.report(request.toString().getBytes(java.nio.charset.StandardCharsets.UTF_8),Values.LANGUAGE)); }
        catch (NativeError error) { throw Values.error(error); }
    }
    /** The library selects the named question as one function, and refuses a missing name or another function in its own words. */
    private Question<?,?> select(String name,String function) {
        var request = Values.JSON.createObjectNode();
        request.put("operation","toolbox");
        request.put("saved",json);
        request.putObject("select").put("name",name).put("function",function);
        report(request);
        return entries.get(name);
    }
    /**
     * Read the saved entries format as JSON.
     * @param json the JSON representation to read
     * @return the fromJson result
     */
    public static Toolbox fromJson(String json) { return new Toolbox(admit("saved",Values.JSON.getNodeFactory().textNode(json)),null); }
    /** Load the saved entries format from a UTF-8 file.
     * @param path the path value
     * @return the load result
     * @throws java.io.IOException if the saved file cannot be read
     */
    public static Toolbox load(java.nio.file.Path path) throws java.io.IOException { return fromJson(java.nio.file.Files.readString(path)); }
    /**
     * Write the saved entries format as JSON.
     * @return the toJson result
     */
    public String toJson() { return json; }
    /**
     * Look up a named typed question.
     * @param name the caller-visible name
     * @return the get result
     */
    public java.util.Optional<Question<?,?>> get(String name) { return java.util.Optional.ofNullable(entries.get(name)); }
    /**
     * Start a builder for this value.
     * @return the builder result
     */
    public static Builder builder() { return new Builder(); }
    /**
     * Read bare named question definitions as JSON.
     * @param json the JSON representation to read
     * @return the fromDefinitions result
     */
    public static Toolbox fromDefinitions(String json) {
        com.fasterxml.jackson.databind.JsonNode definitions;
        try { definitions = Values.parse(json); }
        catch (IllegalArgumentException error) { throw Values.layer("usage.question"); }
        return new Toolbox(admit("questions",definitions),null);
    }
    /**
     * Build a Toolbox value without changing an existing value.
     */
    public static final class Builder {
        private final java.util.Map<String,Question<?,?>> entries = new java.util.LinkedHashMap<>();
        private Builder() {}
        /**
         * Add or replace a named question.
         * @param name the caller-visible name
         * @param question the question to ask
         * @return the put result
         */
        public Builder put(String name, Question<?,?> question) { entries.put(name,question); return this; }
        /**
         * Build this immutable value.
         * @return the build result
         */
        public Toolbox build() {
            var definitions = Values.JSON.createObjectNode();
            entries.forEach((name,question) -> definitions.set(name,Questions.definition(question)));
            return new Toolbox(admit("questions",definitions),entries);
        }
    }
    /**
     * Ask whether the record answers yes.
     * @param name the caller-visible name
     * @return the decide result
     */
    public DecideQuestion decide(String name) { return (DecideQuestion) select(name,"decide"); }
    /**
     * Choose one label for the record.
     * @param name the caller-visible name
     * @return the choose result
     */
    public ChooseQuestion<String> choose(String name) {
        var value = (ChooseQuestion<?>) select(name,"choose");
        return new ChooseQuestion<>(value.definition(),value.name(),Domain.strings(value.domain().words()));
    }
    /**
     * Select the matching labels for the record.
     * @param name the caller-visible name
     * @return the tag result
     */
    public TagQuestion<String> tag(String name) {
        var value = (TagQuestion<?>) select(name,"tag");
        return new TagQuestion<>(value.definition(),value.name(),Domain.strings(value.domain().words()));
    }
    /**
     * Score the record against the required levels.
     * @param name the caller-visible name
     * @return the score result
     */
    public ScoreQuestion score(String name) { return (ScoreQuestion) select(name,"score"); }
    /**
     * Return the filter value.
     * @param name the caller-visible name
     * @return the filter result
     */
    public FilterQuestion filter(String name) { return (FilterQuestion) select(name,"filter"); }
    /**
     * Return the rank value.
     * @param name the caller-visible name
     * @return the rank result
     */
    public RankQuestion rank(String name) { return (RankQuestion) select(name,"rank"); }
    /**
     * Find a matching text span.
     * @param name the caller-visible name
     * @return the find result
     */
    public FindQuestion find(String name) { return (FindQuestion) select(name,"find"); }
    /**
     * Recognize typed mentions in the record.
     * @param name the caller-visible name
     * @return the recognize result
     */
    public RecognizeQuestion recognize(String name) { return (RecognizeQuestion) select(name,"recognize"); }
    /**
     * Find the allowed relations in the record.
     * @param name the caller-visible name
     * @return the relate result
     */
    public RelateQuestion relate(String name) { return (RelateQuestion) select(name,"relate"); }
}
