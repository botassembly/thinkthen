package dev.thinkthen.kotlin

import dev.thinkthen.internal.GeneralCall
import dev.thinkthen.internal.GeneralClient
import dev.thinkthen.internal.NativeError
import dev.thinkthen.kotlin.internal.Decoder
import dev.thinkthen.kotlin.internal.LANGUAGE
import dev.thinkthen.kotlin.internal.decoder
import dev.thinkthen.kotlin.internal.definition
import dev.thinkthen.kotlin.internal.fixedJson
import dev.thinkthen.kotlin.internal.kotlin
import dev.thinkthen.kotlin.internal.layerError
import dev.thinkthen.kotlin.internal.request
import dev.thinkthen.kotlin.internal.translateNative
import java.util.concurrent.CompletableFuture
import java.util.concurrent.CompletionException
import kotlin.coroutines.resume
import kotlin.coroutines.resumeWithException
import kotlinx.coroutines.*
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.flow.*
import kotlinx.serialization.KSerializer
import kotlinx.serialization.json.*
import kotlinx.serialization.serializer

/**
 * A ThinkThen client. Set it up with `ThinkThen { backend = Backend.STUB }` and close it with `use { }`.
 *
 * One-record calls such as [decide] are `suspend` functions that return a [Row]. Many-record calls such as
 * [decideStream], [filter] and [rank] return cold [Flow]s; each collection makes its own call. Closing the client
 * cancels active collections, and later calls throw [ThinkThenException] with `usage.closed`.
 * Scalar failed parents throw [FailedException] at the call; unsure returns successfully.
 * Answered forms retain failed children until the caller explicitly checks or reads them.
 */
public class ThinkThen(build: SettingsBuilder.() -> Unit = {}) : AutoCloseable {
    /** The client's settings. */
    public val settings: Settings = Settings(SettingsBuilder().apply(build))
    @PublishedApi internal val recordJson: Json get() = settings.json
    private val driver: GeneralClient
    /** Cumulative client usage, also available after close. */
    public val usage: Usage get() = usage(translateNative { driver.usage() })
    private val collectors = mutableSetOf<Job>()
    private var closed = false
    init {
        val bytes = settings.encoded(true)
        try { driver = translateNative { GeneralClient(LANGUAGE, bytes.toString(Charsets.UTF_8)) } }
        finally { bytes.fill(0) }
    }
    private fun register(job: Job) = synchronized(collectors) {
        if (closed) throw layerError("usage.closed")
        collectors.add(job)
        Unit
    }

    /** Cancels active collections and releases the engine. Closing twice does nothing. */
    override fun close() {
        synchronized(collectors) {
            if (closed) return
            closed = true
            collectors.toList().forEach { it.cancel() }
        }
        driver.close()
    }

    @PublishedApi internal suspend fun <T, A, D> single(question: SingleQuestion<A, D>, record: T, serializer: () -> KSerializer<*>): Row<A, T> {
        refuseMany(record, question.definition().getValue("function").jsonPrimitive.content)
        val decoder = decoder(question)
        val row = call(question.request(), serializer, null, listOf(record)) { item: T, json -> decoder.row(json, item) }.single()
        if (row is Row.Failed) throw FailedException(row.error, listOf(row))
        return row
    }
    @PublishedApi internal fun <T, A, D> stream(question: SingleQuestion<A, D>, records: Flow<T>, serializer: () -> KSerializer<*>): Flow<Row<A, T>> {
        val decoder = decoder(question)
        return call(question.request(), serializer, records, null) { item: T, json -> decoder.row(json, item) }
    }
    @PublishedApi internal fun <T, A, D> iterable(question: SingleQuestion<A, D>, records: Iterable<T>, serializer: () -> KSerializer<*>): Flow<Row<A, T>> {
        val decoder = decoder(question)
        return call(question.request(), serializer, null, records) { item: T, json -> decoder.row(json, item) }
    }
    @PublishedApi internal fun <T> filterFlow(question: FilterQuestion, records: Flow<T>, serializer: () -> KSerializer<*>): Flow<Row<Boolean, T>> =
        call(question.request(keptAndFailed = true), serializer, records, null, true) { item: T, json -> Decoder.FILTER.row(json, item) }
    @PublishedApi internal fun <T> filterIterable(question: FilterQuestion, records: Iterable<T>, serializer: () -> KSerializer<*>): Flow<Row<Boolean, T>> =
        call(question.request(keptAndFailed = true), serializer, null, records, true) { item: T, json -> Decoder.FILTER.row(json, item) }
    @PublishedApi internal fun <T> rankFlow(question: RankQuestion, records: Flow<T>, serializer: () -> KSerializer<*>): Flow<Row<Long, T>> =
        call(question.request(), serializer, records, null) { item: T, json -> Decoder.RANK.row(json, item) }
    @PublishedApi internal fun <T> rankIterable(question: RankQuestion, records: Iterable<T>, serializer: () -> KSerializer<*>): Flow<Row<Long, T>> =
        call(question.request(), serializer, null, records) { item: T, json -> Decoder.RANK.row(json, item) }

    /**
     * Run any operation the library offers, from a request that names it, such as
     * `buildJsonObject { put("operation", "describe") }`. Each result arrives as JSON; an operation added to the
     * library is callable this way before it has a typed function. Records go in the request's `records` member.
     */
    public fun call(request: JsonObject): Flow<JsonObject> =
        call(request.toString().toByteArray(Charsets.UTF_8), { JsonElement.serializer() }, null, Iterable { emptyList<Any?>().iterator() }) { _: Any?, json -> json }

    /**
     * One general call as a cold flow. Records come from [flow] or [iterable]. When the library asks for a record,
     * the call waits for the caller's next one, so a row that finishes meanwhile arrives with that record or the
     * end of input. Each wait in the library borrows a thread from [Dispatchers.IO]; cancelling the collection
     * cancels the call. A filter asked with [keptAndFailed] keeps each failed row's record for its error.
     */
    private fun <T, R> call(request: ByteArray, serializer: () -> KSerializer<*>, flow: Flow<T>?, iterable: Iterable<T>?,
                            keptAndFailed: Boolean = false, convert: (T, JsonObject) -> R): Flow<R> = flow {
        coroutineScope {
            val job = coroutineContext.job
            register(job)
            val demand = Channel<Unit>(1)
            val input = Channel<T>(Channel.RENDEZVOUS)
            val producer = flow?.let { records -> launch(start = CoroutineStart.LAZY) {
                try {
                    records.collect { value -> demand.receive(); input.send(value) }
                    input.close()
                } catch (error: Throwable) { input.close(error) }
            } }
            // Each record sent and still needed, by position, and a filter's failed records for its error.
            val held = java.util.TreeMap<Long, Any?>()
            val failed = HashMap<Long, Any?>()
            // Records the caller already holds go in the request whole: sent one at a time they are a stream,
            // and the library sends a part-filled batch whenever input pauses. A record Kotlin cannot write
            // as JSON falls back to sending, where it fails in its own row.
            val opening = (iterable as? Collection<T>)?.let { records ->
                withRecords(request, records.map { encode(it, serializer) })?.also { records.forEachIndexed { index, value -> held[index + 1L] = value } }
            }
            val iterator = if (opening != null) emptyList<T>().iterator() else iterable?.iterator()
            var call: GeneralCall? = null
            try {
                currentCoroutineContext().ensureActive()
                val active = translateNative { driver.open(opening ?: request) }
                call = active
                var sent = held.size.toLong()
                while (true) when (val step = native(active) { active.next() }) {
                    is GeneralCall.End -> break
                    is GeneralCall.NeedsInput -> {
                        held.headMap(active.settled(), true).clear()
                        val next = if (producer != null) {
                            producer.start()
                            demand.send(Unit)
                            input.receiveCatching()
                        } else null
                        next?.exceptionOrNull()?.let { throw it }
                        val ended = if (next != null) next.isClosed else !iterator!!.hasNext()
                        if (ended) native(active) { active.endInput() }
                        else {
                            @Suppress("UNCHECKED_CAST") val value = (if (next != null) next.getOrNull() else iterator!!.next()) as T
                            held[++sent] = value
                            val bytes = encode(value, serializer)
                            native(active) { active.send(bytes) }
                        }
                    }
                    is GeneralCall.Result -> {
                        val row = fixedJson.parseToJsonElement(step.json()).jsonObject
                        // Take the row's record before the settled count frees it.
                        val item = record<T>(held, row)
                        held.headMap(active.settled(), true).clear()
                        if (keptAndFailed && row["status"]?.jsonPrimitive?.contentOrNull == "failed") failed[row.getValue("position").jsonPrimitive.long] = item
                        else emit(convert(item, row))
                    }
                }
            } catch (error: NativeError) {
                // A filter ends with one error naming every failed record.
                if (error.failed().isEmpty()) throw error.kotlin()
                // A typed call's failed rows; the general call has none to give, only the error.
                val rows = error.failed().mapNotNull { json ->
                    val row = fixedJson.parseToJsonElement(json).jsonObject
                    convert(record<T>(failed, row), row) as? Row.Failed<*>
                }
                throw FailedException(RowError(error.code(), error.message.orEmpty(), error.httpStatus()), rows)
            } finally {
                // Closing cancels, which wakes a read in progress, and freeing returns at once.
                call?.close(); producer?.cancel(); demand.cancel(); input.cancel(); held.clear(); failed.clear()
                synchronized(collectors) { collectors.remove(job) }
            }
        }
    }
    /** Take the record a row came from out of [records]. */
    @Suppress("UNCHECKED_CAST")
    private fun <T> record(records: MutableMap<Long, Any?>, row: JsonObject): T = row["position"]?.let { records.remove(it.jsonPrimitive.long) } as T
    /** One record as JSON: text, null for a missing value, or a JSON record. A value Kotlin cannot write fails in its own row. */
    @Suppress("UNCHECKED_CAST")
    private fun encode(value: Any?, serializer: () -> KSerializer<*>): ByteArray {
        if (value == null || value === JsonNull) return "null".toByteArray(Charsets.UTF_8)
        val element = if (value is String) JsonPrimitive(value) else jsonLike(value) ?: recordJson.encodeToJsonElement(serializer() as KSerializer<Any>, value)
        val json = element.toString()
        return if (Charsets.UTF_8.newEncoder().canEncode(json)) json.toByteArray(Charsets.UTF_8) else INVALID
    }
    /**
     * Wait in the library on a thread borrowed from [Dispatchers.IO]; cancelling the caller cancels the call.
     * A library error stays a [NativeError], so the caller can read a kept-only filter's failed rows.
     */
    private suspend fun <T> native(call: GeneralCall, operation: () -> T): T = suspendCancellableCoroutine { continuation ->
        continuation.invokeOnCancellation { call.cancel() }
        CompletableFuture.supplyAsync({ operation() }, Dispatchers.IO.asExecutor()).whenComplete { result, error ->
            if (error == null) continuation.resume(result)
            else {
                val cause = (error as? CompletionException)?.cause ?: error
                continuation.resumeWithException(cause)
            }
        }
    }
}

/** The request with the encoded records in it, or null when one has no JSON form. */
private fun withRecords(request: ByteArray, records: List<ByteArray>): ByteArray? =
    if (records.any { it === INVALID }) null
    else (String(request, 0, request.size - 1, Charsets.UTF_8) + records.joinToString(",", ",\"records\":[", "]}") { String(it, Charsets.UTF_8) }).toByteArray(Charsets.UTF_8)

/** A record the library reads as one that fails in its own row: these bytes are not JSON. */
private val INVALID = byteArrayOf(0xff.toByte())

/** The library's usage JSON as Kotlin's [Usage]. */
private fun usage(json: String): Usage {
    val value = fixedJson.parseToJsonElement(json).jsonObject
    fun count(name: String, from: JsonObject = value): ULong = from.getValue(name).jsonPrimitive.content.toULong()
    fun tokens(name: String): TokenUsage {
        val entry = value.getValue(name).jsonObject
        return TokenUsage(entry["reported"]?.takeUnless { it == JsonNull }?.jsonPrimitive?.content?.toULong(), count("unknown_attempts", entry))
    }
    return Usage(count("attempts"), count("responses"), count("status_retries"), count("connection_retries"), count("request_body_bytes"),
        count("active_attempts"), count("active_calls"), tokens("input_tokens"), tokens("output_tokens"))
}

/**
 * Refuses a collection, sequence, flow, iterator or array passed as one record, which would be judged as a single
 * record. A JSON array is one record. The request has no place to say so, so the library words the error.
 */
private fun refuseMany(record: Any?, function: String) {
    val type = record?.javaClass ?: return
    if (record is JsonElement) return
    if (record is Iterable<*> || record is Sequence<*> || record is Flow<*> || record is Iterator<*> ||
        record is java.util.stream.BaseStream<*, *> || type.isArray)
        throw layerError("usage.record-kind", function)
}

/** The record serializer for [T] from the client's own `json` serializers module. */
@PublishedApi internal inline fun <reified T> ThinkThen.recordSerializer(): KSerializer<T> = recordJson.serializersModule.serializer<T>()

/** Host conversion only; the engine retains ownership of record and question validation. */
private fun jsonLike(value: Any?): JsonElement? {
    return when (value) {
    null -> JsonNull
    is JsonElement -> value
    is String -> JsonPrimitive(value)
    is Boolean -> JsonPrimitive(value)
    is Number -> JsonPrimitive(value)
    is Map<*, *> -> if (value.keys.all { it is String }) {
        val fields = value.entries.map { (key, entry) -> key as String to (jsonLike(entry) ?: return null) }
        JsonObject(fields.toMap())
    } else null
    is List<*> -> JsonArray(value.map { jsonLike(it) ?: return null })
    else -> null
}

}
