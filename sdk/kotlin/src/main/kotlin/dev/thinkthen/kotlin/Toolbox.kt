package dev.thinkthen.kotlin

import dev.thinkthen.kotlin.internal.Domain

import dev.thinkthen.internal.GeneralClient
import dev.thinkthen.kotlin.internal.LANGUAGE
import dev.thinkthen.kotlin.internal.layerError
import dev.thinkthen.kotlin.internal.translateNative
import dev.thinkthen.kotlin.internal.decodeQuestion
import dev.thinkthen.kotlin.internal.definition
import dev.thinkthen.kotlin.internal.fixedJson
import dev.thinkthen.kotlin.internal.immutableMap
import java.nio.file.Files
import java.nio.file.Path
import kotlin.reflect.KClass
import kotlinx.serialization.json.*

/**
 * Named typed questions that can be saved and loaded.
 *
 * Build one with `Toolbox { "route"(ChooseQuestion(...)) }` or `Toolbox(mapOf(...))`, save it with [toJson], and read it
 * back with [fromJson] or [load]. Typed selectors such as `choose("route")` return the question and throw
 * [UsageException] with `usage.name` when no question has the name, `usage.function` when it is another function's, or `usage.question` when its saved choices or labels are not the enum's, in order; the library words each. Pass the question to its matching call.
 */
public class Toolbox private constructor(admitted: JsonObject, originals: Map<String, EntryQuestion<*, *>>? = null) {
    /** A toolbox of [entries], checked by the engine. */
    public constructor(entries: Map<String, EntryQuestion<*, *>>) :
        this(admit("questions", JsonObject(entries.mapValues { it.value.definition() })), entries)

    private val json = admitted.getValue("saved").jsonPrimitive.content

    /** Every question by name, in order. */
    public val entries: Map<String, EntryQuestion<*, *>> =
        immutableMap(originals ?: admitted.getValue("questions").jsonObject.mapValues { decodeQuestion(it.value.jsonObject) })

    /** The toolbox in the saved `entries` format that [fromJson] and [load] read. */
    public fun toJson(): String = json

    /** The library selects the named question as [function], with the caller's enum [labels] when given, and refuses a missing name, another function or another domain in its own words. */
    private fun selected(name: String, function: String, labels: List<String>? = null): EntryQuestion<*, *> {
        val request = buildJsonObject {
            put("operation", "toolbox"); put("language", LANGUAGE); put("saved", json)
            putJsonObject("select") {
                put("name", name); put("function", function)
                if (labels != null) putJsonArray("labels") { labels.forEach { add(it) } }
            }
        }.toString().toByteArray(Charsets.UTF_8)
        translateNative { GeneralClient.report(request, LANGUAGE) }
        return entries.getValue(name)
    }
    public fun decide(name: String): DecideQuestion = selected(name, "decide") as DecideQuestion
    public fun score(name: String): ScoreQuestion = selected(name, "score") as ScoreQuestion
    public fun filter(name: String): FilterQuestion = selected(name, "filter") as FilterQuestion
    public fun rank(name: String): RankQuestion = selected(name, "rank") as RankQuestion
    public fun find(name: String): FindQuestion = selected(name, "find") as FindQuestion
    public fun recognize(name: String): RecognizeQuestion = selected(name, "recognize") as RecognizeQuestion
    public fun relate(name: String): RelateQuestion = selected(name, "relate") as RelateQuestion
    public fun choose(name: String): ChooseQuestion<String> {
        val value = selected(name, "choose") as ChooseQuestion<*>
        return ChooseQuestion(value.question, value.choices, value.threshold, value.field, value.name, value.descriptions)
    }
    public fun <E : Enum<E>> choose(name: String, type: KClass<E>): ChooseQuestion<E> {
        val domain = Domain.enums(type)
        val value = selected(name, "choose", domain.words) as ChooseQuestion<*>
        return ChooseQuestion(value.question, type, value.threshold, value.field, value.name,
            value.descriptions.mapKeys { domain.read(it.key) })
    }
    public fun tag(name: String): TagQuestion<String> {
        val value = selected(name, "tag") as TagQuestion<*>
        return TagQuestion(value.question, value.labels, value.threshold, value.field, value.name, value.descriptions)
    }
    public fun <E : Enum<E>> tag(name: String, type: KClass<E>): TagQuestion<E> {
        val domain = Domain.enums(type)
        val value = selected(name, "tag", domain.words) as TagQuestion<*>
        return TagQuestion(value.question, type, value.threshold, value.field, value.name,
            value.descriptions.mapKeys { domain.read(it.key) })
    }

    /** Every question as annotation questions for [annotate]. Throws [IllegalArgumentException] when the toolbox holds a filter or rank question, which annotate cannot ask. */
    public fun forAnnotation(): AnnotationQuestions = AnnotationQuestions(entries.mapValues { (name, question) ->
        question as? AnnotationQuestion<*, *> ?: throw IllegalArgumentException("Toolbox entry $name cannot be asked in a form; use filter or rank separately")
    })

    /** Two toolboxes are equal when their saved forms are, so a loaded toolbox equals the one that was saved. */
    override fun equals(other: Any?): Boolean = other is Toolbox && json == other.json
    override fun hashCode(): Int = json.hashCode()
    override fun toString(): String = "Toolbox($entries)"

    /** Reads toolboxes. */
    public companion object {
        /** Reads a toolbox saved by [toJson], in the `entries` format. */
        public fun fromJson(json: String): Toolbox = Toolbox(admit("saved", JsonPrimitive(json)))

        /** Load the saved `entries` format from a UTF-8 file. */
        public fun load(path: Path): Toolbox = fromJson(Files.readString(path))

        /** Read bare named question definitions, checked by the engine. */
        public fun fromDefinitions(json: String): Toolbox {
            val definitions = try { fixedJson.parseToJsonElement(json) } catch (_: kotlinx.serialization.SerializationException) { throw layerError("usage.question") }
            return Toolbox(admit("questions", definitions))
        }

        /** Run the toolbox operation with one member, saved text or named questions. */
        private fun admit(member: String, value: JsonElement): JsonObject {
            // Naming Kotlin lets the library word a refusal's hint with Kotlin's functions.
            val request = buildJsonObject { put("operation", "toolbox"); put("language", LANGUAGE); put(member, value) }.toString().toByteArray(Charsets.UTF_8)
            return fixedJson.parseToJsonElement(translateNative { GeneralClient.report(request, LANGUAGE) }).jsonObject
        }

        /** Read the saved `entries` format from a JSON element. */
        public fun parse(value: JsonElement): Toolbox = fromJson(value.toString())
    }
}

/** Named questions that [annotate] asks about one record. Filter and rank cannot be entries. */
public class AnnotationQuestions(entries: Map<String, AnnotationQuestion<*, *>>) {
    /** Every question by name, in order. */
    public val entries: Map<String, AnnotationQuestion<*, *>> = immutableMap(entries)

    override fun equals(other: Any?): Boolean = other is AnnotationQuestions && entries == other.entries
    override fun hashCode(): Int = entries.hashCode()
    override fun toString(): String = "AnnotationQuestions($entries)"

    /** Reads annotation questions. */
    public companion object {
        /** Reads an annotate question's definition, such as `{"questions": {...}}`, checked by the engine. */
        public fun parse(value: JsonElement): AnnotationQuestions {
            val question = if (value is JsonObject) JsonObject(value + ("function" to JsonPrimitive("annotate"))) else value
            val request = buildJsonObject { put("operation", "question"); put("question", question) }.toString().toByteArray(Charsets.UTF_8)
            translateNative { GeneralClient.report(request, LANGUAGE) }
            return AnnotationQuestions(question.jsonObject.getValue("questions").jsonObject.mapValues {
                decodeQuestion(it.value.jsonObject) as AnnotationQuestion<*, *>
            })
        }
    }
}

/** Builds a [Toolbox] inside `Toolbox { }`. */
@ThinkThenDsl
public class ToolboxBuilder {
    private val entries = linkedMapOf<String, EntryQuestion<*, *>>()

    /** Adds [question] under this name, as in `"route"(ChooseQuestion(...))`. */
    public operator fun String.invoke(question: EntryQuestion<*, *>): Unit { entries[this] = question }

    /** The toolbox, checked by the engine. */
    public fun build(): Toolbox = Toolbox(entries)
}

/** Builds a toolbox: `Toolbox { "route"(ChooseQuestion("Which team?", listOf("billing", "shipping"))) }`. */
public fun Toolbox(build: ToolboxBuilder.() -> Unit): Toolbox = ToolboxBuilder().apply(build).build()
