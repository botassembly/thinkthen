package consumer

import dev.thinkthen.kotlin.*
import java.nio.file.Files
import java.nio.file.Path
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.async
import kotlinx.coroutines.cancel
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.flow.*
import kotlinx.coroutines.runBlocking
import kotlinx.serialization.json.*
import kotlin.time.Duration.Companion.milliseconds

private suspend fun <A, T> collectRows(
    rows: Flow<Row<A, T>>, expected: JsonArray, selected: Backend, name: String?, clientModel: String,
    answer: (A) -> JsonElement, detail: (Detail) -> JsonElement,
) {
    var count = 0
    rows.collect { row ->
            check(count < expected.size) { "Unexpected row ${row.position}" }
            val source = requireNotNull(row.source) { "Missing source metadata" }
            check(source.name == name) { "Execution name changed" }
            check(source.model == clientModel) { "Source model changed" }
            check(source.questionIdentity.isNotEmpty()) { "Missing question identity" }
            assertRow(row, expected[count++].jsonObject, selected, answer, detail)
    }
    check(count == expected.size) { "Missing result rows: $count expected ${expected.size}" }
}

private fun rules(question: JsonObject): List<RelationRule> = question.required("rules").jsonArray.map {
    val rule = it.jsonObject
    RelationRule(relation = rule.required("relation").jsonPrimitive.content,
        source = rule.required("source").jsonPrimitive.content,
        target = rule.required("target").jsonPrimitive.content,
        reads = rule["reads"]?.jsonPrimitive?.content,
        either = rule["either"]?.jsonPrimitive?.boolean ?: false)
}

private suspend fun exercise(client: ThinkThen, request: JsonObject, expected: JsonArray, selected: Backend, model: String, generic: Boolean = false) {
    val q = request.required("question").jsonObject
    val records = request.required("records").jsonArray.toList()
    val input = records
    val field = q.pointer()
    val text = q["question"]?.jsonPrimitive?.content
    val name = request["name"]?.jsonPrimitive?.content
    when (q.required("function").jsonPrimitive.content) {
        "decide" -> collectRows(if (generic) client.decideStream(DecideQuestion(requireNotNull(text),q.threshold(),field,name),input)
            else client.decideStream(requireNotNull(text), input, q.threshold(), field, name), expected, selected, name, model,
            { JsonPrimitive(it) }, { error("DecideQuestion has no detail") })
        "choose" -> collectRows(client.chooseStream(requireNotNull(text), input, q.strings("choices"), q.cut(), field, name), expected, selected, name, model,
            { JsonPrimitive(it) }, { contractValue(it) })
        "tag" -> collectRows(client.tagStream(requireNotNull(text), input, q.strings("labels"), q.cut(), field, name), expected, selected, name, model,
            { contractValue(it) }, { contractValue(it) })
        "score" -> collectRows(client.scoreStream(requireNotNull(text), input, q.strings("levels"), field, name), expected, selected, name, model,
            { JsonPrimitive(it) }, { contractValue(it) })
        "find" -> collectRows(client.findStream(requireNotNull(text), input, q.cut(), field, name), expected, selected, name, model,
            { span -> span?.let { contractValue(it) } ?: JsonNull },
            { error("FindQuestion has no detail") })
        "recognize" -> collectRows(client.recognizeStream(input, q.strings("kinds"), q.cut(), field, name), expected, selected, name, model,
            { contractValue(it) }, { contractValue(it) })
        "relate" -> collectRows(client.relateStream(input, rules(q), q.cut(), field, name), expected, selected, name, model,
            { contractValue(it) }, { contractValue(it) })
        "annotate" -> {
            val toolbox = AnnotationQuestions.parse(buildJsonObject { put("questions", q.required("questions")) })
            collectRows(client.annotateStream(toolbox, input, field, name), expected, selected, name, model,
                { contractValue(it) }, { error("AnnotateQuestion has no detail") })
        }
        "filter" -> filterContract(client, requireNotNull(text), records, q.cut(), field, name, expected, selected)
        "rank" -> collectRows(
            client.rank(requireNotNull(text), input, q.strings("levels"), q["top"]?.jsonPrimitive?.int, field, name).map { item ->
                check(item.item === records[(item.position - 1L).toInt()]) { "RankQuestion item ${item.item} differs from its input" }
                item
            }, expected, selected, name, model, { JsonPrimitive(it) }, { contractValue(it) })
        else -> error("Unknown shared function; update the public consumer")
    }
}

private suspend fun runSample(path: Path, sample: JsonObject, selected: Backend, defaults: JsonObject, stub: Boolean, generic: Boolean = false) {
    val request = sample.required("request").jsonObject
    val settings = defaults + (sample["client"]?.jsonObject ?: emptyMap())
    fun client(address: String?): ThinkThen = ThinkThen {
        backend = selected; url = address; apiKey = if(stub) null else ApiKey("loopback-only")
        model = settings["model"]?.jsonPrimitive?.contentOrNull
        batch = settings["batch"]?.jsonPrimitive?.intOrNull
        retry = RetryPolicy(settings["retry"]?.jsonObject?.get("max_retries")?.jsonPrimitive?.int ?: 0,0.milliseconds,10000.milliseconds)
    }
    val outcome = sample.required("expected")
    val expected = if (outcome is JsonArray) outcome else JsonArray(emptyList())
    suspend fun checked(address: String?) {
        try {
            client(address).use { client ->
                if (sample["cancelled"]?.jsonPrimitive?.boolean == true) coroutineScope {
                    async(start = CoroutineStart.UNDISPATCHED) {
                        currentCoroutineContext().cancel()
                        exercise(client,request,expected,selected,settings["model"]?.jsonPrimitive?.contentOrNull ?: "stub",generic)
                    }.await()
                } else exercise(client,request,expected,selected,settings["model"]?.jsonPrimitive?.contentOrNull ?: "stub",generic)
                check(outcome is JsonArray) { "Expected admission failure: $path" }
            }
        } catch (error: CancellationException) {
            check(sample["cancelled"]?.jsonPrimitive?.boolean == true && outcome is JsonObject && outcome.required("error").jsonPrimitive.content == "local.cancelled") { "Unexpected cancellation: $path" }
        } catch (error: ThinkThenException) {
            check(outcome is JsonObject && error.code == outcome.required("error").jsonPrimitive.content) { "Unexpected admission error: $error" }
            check(error.httpStatus == outcome["http_status"]?.jsonPrimitive?.int) { "Call error HTTP status: $error" }
        }
    }
    if(stub) checked(null)
    else Fixture.case(path).use { fixture ->
        checked(fixture.url)
        check(fixture.command("count").toInt() == sample.required("requests").jsonPrimitive.int) { "Wrong request count for $path/$selected" }
    }
}
suspend fun stubCases(path: Path) {
    val samples = Json.parseToJsonElement(Files.readString(path)).jsonArray
    samples.forEach { runSample(path,it.jsonObject,Backend.STUB,buildJsonObject {},true) }
}
/** Saved words in the other order from the shared toolbox's billing, shipping. */
private enum class Reversed { shipping, billing }
/** Words none of which the shared form's choices hold. */
private enum class Unrelated { other }
/** The saved entries form of named question definitions, as a saved toolbox holds them. */
private fun savedEntries(definitions: JsonObject): String = buildJsonObject {
    putJsonObject("entries") { definitions.forEach { (key, question) -> putJsonObject(key) { put("question", question) } } }
}.toString()
/** Each case the core and a layer both refuse gives the core's code and words. */
private suspend fun layerRefusalCases(directory: Path) {
    val fixture = Json.parseToJsonElement(Files.readString(directory.resolve("public-contract/layer-refusals.json"))).jsonObject
    val toolbox = Toolbox.fromDefinitions(fixture.required("toolbox").toString())
    // With two choices the best reaches a cut of one half, so the stub's answer is sure and its word is read.
    val questions = AnnotationQuestions(mapOf("topic" to ChooseQuestion("Which topic?", listOf("billing", "shipping"), Threshold.cut(0.5))))
    val answers = ThinkThen { backend = Backend.STUB }.use { client -> client.annotate(questions, "Bill me").answer() }
    val cases = fixture.required("cases").jsonArray
    for (element in cases) {
        val sample = element.jsonObject
        val name = sample.required("name").jsonPrimitive.content
        val select = sample["select"]?.jsonObject
        val selected = select?.required("name")?.jsonPrimitive?.content
        val entry = sample["entry"]?.jsonPrimitive?.content
        val refused: () -> Unit = when (sample.required("boundary").jsonPrimitive.content + ":" + (sample["site"]?.jsonPrimitive?.content ?: select?.required("function")?.jsonPrimitive?.content)) {
            "toolbox:decide" -> { { toolbox.decide(selected!!) } }
            "toolbox:choose" -> { { toolbox.choose(selected!!, Reversed::class) } }
            "layer:form_name", "layer:form_function" -> { { answers.decide(entry!!) } }
            "layer:saved_domain" -> { { answers.choose("topic", Reversed::class) } }
            "layer:answer_label" -> {
                // An enum whose words are not the saved ones is refused before any word is read.
                check(runCatching { answers.choose("topic", Unrelated::class) }.exceptionOrNull().let { it is ThinkThenException && it.code == "usage.question" })
                println("Kotlin layer refusal: $name: not applicable: a form read checks the saved words against the enum first, so no answer word outside it is read")
                continue
            }
            "layer:nonfinite_threshold" -> {
                println("Kotlin layer refusal: $name: not applicable: only Zig names this site, for a bar its JSON writer cannot carry")
                continue
            }
            // Kotlin's own saved read and selection, which the library refuses in Kotlin's words.
            "saved:filter" -> { { Toolbox.fromJson(savedEntries(sample.required("toolbox").jsonObject)).filter(selected!!) } }
            else -> error("Unclassified layer refusal: $name")
        }
        try {
            refused()
            error("Accepted layer refusal case: $name")
        } catch (error: ThinkThenException) {
            check(error.code == sample.required("code").jsonPrimitive.content) { "Layer refusal code: $name: ${error.code}" }
            val message = (sample["messages"]?.jsonObject?.required("kotlin") ?: sample.required("message")).jsonPrimitive.content
            check(error.message == message) { "Layer refusal message: $name: ${error.message}" }
        }
        println("Kotlin layer refusal: $name")
    }
}
private fun admissionCases(directory: Path) {
    val samples = Json.parseToJsonElement(Files.readString(directory.resolve("public-contract/usage-admission.json"))).jsonArray
    var count = 0
    for (element in samples) {
        val sample = element.jsonObject
        if (sample.required("kind").jsonPrimitive.content != "admission") continue
        val name = sample.required("name").jsonPrimitive.content
        val boundary = sample.required("boundary").jsonPrimitive.content
        var expected = sample.required("message").jsonPrimitive.content
        var input = sample.required("input")
        val route = when (boundary) {
            "settings" -> {
                val reason = sample["not_applicable"]?.jsonObject?.get("kotlin")?.jsonPrimitive?.content
                check(!reason.isNullOrBlank()) { "Unmarked Kotlin admission skip: $name" }
                println("Kotlin admission: $name: not applicable: $reason")
                count++
                continue
            }
            "toolbox" -> "direct: Toolbox.fromJson admits the saved toolbox unchanged"
            "question" -> {
                input = buildJsonObject {
                    put("entries", buildJsonObject {
                        put("case", buildJsonObject { put("question", input) })
                    })
                }
                check(expected.startsWith("question.")) { "Unexpected question diagnostic context" }
                expected = "toolbox.entries.[0].question." + expected.removePrefix("question.")
                "public projection: raw question inside a saved Toolbox.fromJson entry; Toolbox.parse coerces host fields"
            }
            else -> error("Unclassified admission boundary: $boundary")
        }
        try {
            Toolbox.fromJson(input.toString())
            error("Accepted admission case: $name")
        } catch (error: ThinkThenException) {
            check(error.code == sample.required("code").jsonPrimitive.content) { "Admission code: $name" }
            check(error.message == expected) { "Admission message: $name: ${error.message} != $expected" }
            check(!error.message.orEmpty().contains("secret-placeholder")) { "Admission leaked a secret: $name" }
        }
        println("Kotlin admission: $name: $route")
        count++
    }
    check(count > 0) { "No Kotlin admission cases classified" }
}

// Feature: installed Kotlin questions execute the shared option boundaries.
private suspend fun optionCases(path: Path) {
    for (element in Json.parseToJsonElement(Files.readString(path)).jsonArray) {
        val sample = element.jsonObject
        val request = sample.required("request").jsonObject
        val failure = sample["expected_error"]?.jsonPrimitive?.content
        if (failure != null) {
            val saved = buildJsonObject { put("entries",buildJsonObject { put("case",buildJsonObject { put("question",request.required("question")) }) }) }
            try {
                if (request.required("question").jsonObject.required("function").jsonPrimitive.content == "annotate")
                    AnnotationQuestions.parse(request.required("question"))
                else Toolbox.fromJson(saved.toString())
                error("Accepted invalid shared option: $path")
            }
            catch (error: ThinkThenException) { check(error.code == failure) { "Wrong option admission: $error expected $failure" } }
        } else {
            runSample(path,sample,Backend.STUB,sample.required("client").jsonObject,true)
            val equivalent = JsonObject(sample + ("request" to sample.required("equivalent_request")))
            runSample(path,equivalent,Backend.STUB,sample.required("client").jsonObject,true)
        }
    }
}

// Feature: filter keeps exactly the shared answered-true filter inputs; filterRows shows every row.
private suspend fun keptItemsCase(path: Path, selected: Backend, defaults: JsonObject) {
    val sample = Json.parseToJsonElement(Files.readString(path)).jsonObject
    val request = sample.required("request").jsonObject
    val question = request.required("question").jsonObject
    val records = request.required("records").jsonArray.toList()
    val expected = sample.required("expected").jsonArray
    val wanted = expected.filter { it.jsonObject["answer"] == JsonPrimitive(true) }
        .map { records[(it.jsonObject.required("position").jsonPrimitive.int)-1] }
    fun client(fixture: Fixture) = ThinkThen { backend = selected; url = fixture.url; apiKey = ApiKey("loopback-only")
        model = defaults["model"]?.jsonPrimitive?.contentOrNull
        batch = defaults["batch"]?.jsonPrimitive?.intOrNull
        retry = RetryPolicy(0,0.milliseconds,10000.milliseconds)
    }
    Fixture.case(path).use { fixture ->
        client(fixture).use { client ->
            val actual = mutableListOf<JsonElement>()
            val failed = expected.filter { it.jsonObject["status"] == JsonPrimitive("failed") }
            try {
                client.filter(question.required("question").jsonPrimitive.content,records,question.cut(),question.pointer()).toList(actual)
                check(failed.isEmpty()) { "filter hid a failed record" }
            } catch (failure: FailedException) {
                check(failure.rows.map { it.position } == failed.map { it.jsonObject.required("position").jsonPrimitive.long }) { "filter failures changed" }
                check(failure.code == failed.first().jsonObject.required("error").jsonObject.required("code").jsonPrimitive.content)
            }
            check(actual == wanted && actual.indices.all { actual[it] === wanted[it] }) { "filter changed shared filter inputs" }
        }
        check(fixture.command("count").toInt() == sample.required("requests").jsonPrimitive.int)
    }
}

fun main(args: Array<String>) = runBlocking {
    val directory = Path.of(args[0])
    if (args.getOrNull(1) != "--entry-forms") {
        admissionCases(directory.parent)
        layerRefusalCases(directory.parent)
    }
    optionCases(directory.parent.parent.resolve("construction/options.json"))
    val manifest = Json.parseToJsonElement(Files.readString(directory.resolve("manifest.json"))).jsonObject
    val defaults = manifest.required("client").jsonObject
    for (selected in listOf(Backend.SYSTEMONE,Backend.OPENAI)) {
        val path = directory.resolve("decide-field-name.json")
        runSample(path,Json.parseToJsonElement(Files.readString(path)).jsonObject,selected,defaults,false,generic=true)
        keptItemsCase(directory.resolve("filter-rows.json"),selected,defaults)
    }
    if (args.getOrNull(1) == "--entry-forms") {
        val path = directory.resolve("usage-annotation-rank.json")
        val sample = Json.parseToJsonElement(Files.readString(path)).jsonObject
        for (selected in listOf(Backend.SYSTEMONE,Backend.OPENAI)) runSample(path,sample,selected,defaults,false)
        return@runBlocking
    }
    for(name in manifest.required("cases").jsonArray) {
        val path = directory.resolve(name.jsonPrimitive.content)
        val sample = Json.parseToJsonElement(Files.readString(path)).jsonObject
        for(selected in listOf(Backend.SYSTEMONE,Backend.OPENAI)) runSample(path,sample,selected,defaults,false)
    }
    for(name in manifest.required("source_cases").jsonArray) {
        val path = directory.resolve(name.jsonPrimitive.content)
        for(selected in listOf(Backend.SYSTEMONE,Backend.OPENAI)) sourceCase(path,selected,defaults)
    }
}

// Feature: a filter over records made one at a time frees each declined record once the call has
// settled it, so it holds only the records in flight and the failed ones.
private suspend fun sourceCase(path: Path, selected: Backend, defaults: JsonObject) {
    val sample = Json.parseToJsonElement(Files.readString(path)).jsonObject
    val source = sample.required("source").jsonObject
    val expected = sample.required("expected").jsonObject
    fun number(name: String) = source.required(name).jsonPrimitive.int
    val made = mutableListOf<java.lang.ref.WeakReference<String>>()
    fun alive(): Int { System.gc(); return made.count { it.get() != null } }
    var given = 0
    val records = flow {
        for (n in 1..number("count")) {
            given = maxOf(given, alive())
            val text = if ("empty_every" in source && n % number("empty_every") == number("empty_from")) String(CharArray(0))
                else source.required(if (n % 2 == 1) "odd" else "even").jsonPrimitive.content.replace("{n}", n.toString())
            made += java.lang.ref.WeakReference(text)
            emit(text)
        }
    }
    // The failure that carries the failed records reaches this code down the coroutine library's own
    // stack, whose frames above hold it until they return. The filter runs in its own function and the
    // count waits for one yield, so that stack has unwound before the records are counted.
    val (kept, keptPeak, failed) = runSource(path, selected, defaults, sample, records, ::alive)
    val peak = maxOf(keptPeak, given)
    kotlinx.coroutines.yield()
    check(kept == expected.required("kept").jsonPrimitive.int) { "Source case kept $kept" }
    check(failed == expected.required("failed").jsonArray.map { it.jsonPrimitive.long }) { "Source case failed $failed" }
    check(peak <= expected.required("max_held").jsonPrimitive.int) { "Source case held $peak records at once" }
    val after = alive()
    check(after == expected.required("held_after").jsonPrimitive.int) { "Source case held $after records after the call" }
    println("Kotlin source case ${path.fileName} on $selected: at most $peak held")
}

private suspend fun runSource(path: Path, selected: Backend, defaults: JsonObject, sample: JsonObject, records: Flow<String>, alive: () -> Int): Triple<Int, Int, List<Long>> {
    val expected = sample.required("expected").jsonObject
    var kept = 0
    var peak = 0
    var failed = emptyList<Long>()
    Fixture.case(path).use { fixture ->
        ThinkThen { backend = selected; url = fixture.url; apiKey = ApiKey("loopback-only")
            model = defaults["model"]?.jsonPrimitive?.contentOrNull
            batch = sample.required("client").jsonObject.required("batch").jsonPrimitive.int
            retry = RetryPolicy(0,0.milliseconds,10000.milliseconds)
        }.use { client ->
            try {
                client.filter(sample.required("request").jsonObject.required("question").jsonObject.required("question").jsonPrimitive.content, records).collect { item ->
                    check(item.startsWith("keep")) { "Kept a declined record: $item" }
                    kept++
                    peak = maxOf(peak, alive())
                }
            } catch (failure: FailedException) {
                check(failure.code == expected["error"]?.jsonPrimitive?.content) { "Source case error ${failure.code}" }
                failed = failure.rows.map { it.position }
                val record = expected.required("failed_item").jsonPrimitive.content
                failure.rows.forEach { row -> check(row.item == record) { "Failed row ${row.position} carries ${row.item}" } }
            }
        }
    }
    return Triple(kept, peak, failed)
}

// The public filter exposes kept items and failed rows; answered-no rows have no public view.
private suspend fun filterContract(client: ThinkThen, text: String, records: List<JsonElement>, threshold: Threshold.Cut?, field: Pointer?, name: String?, expected: JsonArray, selected: Backend) {
    val kept = mutableListOf<JsonElement>()
    val wanted = expected.filter { it.jsonObject["answer"] == JsonPrimitive(true) }.map { records[it.jsonObject.required("position").jsonPrimitive.int - 1] }
    val failed = expected.filter { it.jsonObject["status"] == JsonPrimitive("failed") }
    try {
        client.filter(text, records, threshold, field, name).toList(kept)
        check(failed.isEmpty()) { "Filter hid failed records" }
    } catch (failure: FailedException) {
        check(failure.rows.size == failed.size)
        failure.rows.zip(failed).forEach { (row, wantedRow) ->
            assertRow(row, wantedRow.jsonObject, selected, { error("Failed has no answer") }, { error("Failed has no detail") })
            check(row.item === records[(row.position - 1).toInt()])
        }
    }
    check(kept == wanted && kept.indices.all { kept[it] === wanted[it] })
}
