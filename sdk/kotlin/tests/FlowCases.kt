package consumer

import dev.thinkthen.kotlin.*
import java.nio.file.Files
import java.nio.file.Path
import kotlinx.serialization.json.*
import kotlin.time.Duration.Companion.milliseconds
import kotlinx.coroutines.*
import kotlinx.coroutines.flow.*
import kotlinx.serialization.Serializable

@Serializable private data class RankTicket(val id: Int, val body: String)

// Feature: take stops upstream while it waits to hand over its next record.
// A row reaches the collector only once the library is given the next record or the end, so the input keeps going.
private suspend fun earlyStop() = coroutineScope {
    val stopped = CompletableDeferred<Unit>()
    var produced = 0
    ThinkThen { backend = Backend.STUB; batch = 1 }.use { client ->
        val records = flow {
            try { repeat(1000) { produced++; emit("record $it") } }
            finally { stopped.complete(Unit) }
        }
        val rows = client.decideStream("Ready?", records).take(1).toList()
        check(rows.size == 1 && produced < 1000) { "take(1) drained the input: $produced records" }
        stopped.await()
    }
}

// Feature: cancelling a stream while it waits for input returns promptly and cancels the producer.
private suspend fun blockedInput() = coroutineScope {
    val entered = CompletableDeferred<Unit>()
    val stopped = CompletableDeferred<Unit>()
    ThinkThen { backend = Backend.STUB }.use { client ->
        val collector = launch {
            client.decideStream("Ready?", flow<String> {
                try { entered.complete(Unit); awaitCancellation() }
                finally { stopped.complete(Unit) }
            }).collect()
        }
        entered.await()
        val start = System.nanoTime()
        collector.cancelAndJoin()
        check(System.nanoTime() - start < 2_000_000_000L) { "Cancelling a stream waiting for input was slow" }
        check(collector.isCancelled)
        stopped.await()
    }
}

// Feature: upstream and downstream exceptions preserve their identity and release producers.
private suspend fun exceptionCleanup() = coroutineScope {
    ThinkThen { backend = Backend.STUB; batch = 1 }.use { client ->
        val upstream = IllegalStateException("upstream consumer marker")
        try {
            client.decideStream("Ready?", flow<String> { throw upstream }).collect()
            error("Expected upstream exception")
        } catch (failure: IllegalStateException) { check(failure === upstream) }
        val entered = CompletableDeferred<Unit>()
        val stopped = CompletableDeferred<Unit>()
        val downstream = IllegalArgumentException("downstream consumer marker")
        try {
            client.decideStream("Ready?", flow {
                try { emit("alpha"); entered.complete(Unit); repeat(1000) { emit("record $it") } }
                finally { stopped.complete(Unit) }
            }).collect { entered.await(); throw downstream }
            error("Expected downstream exception")
        } catch (failure: IllegalArgumentException) { check(failure === downstream) }
        stopped.await()
        check(client.decide("Ready?", "still usable") !is Row.Failed)
    }
}

// Feature: a collector cancels a native pull without waiting for a held reply.
// The existing arrived/closed events prove backend cancellation without sleeps.
private suspend fun nativeCancellation(mode: String, stream: Boolean, backend: Backend) = coroutineScope {
    Fixture.held(mode).use { fixture ->
        ThinkThen { this.backend = backend; url = fixture.url; apiKey = ApiKey("loopback-only"); batch = 1; retry = RetryPolicy(0, 0.milliseconds, 60000.milliseconds) }.use { client ->
            val operation = async {
                if (stream) client.decideStream("Ready?", flowOf("alpha")).collect()
                else client.decide("Ready?", "alpha")
            }
            check(fixture.command("arrived") == "arrived")
            val paid = fixture.command("count")
            operation.cancel()
            try { operation.await(); error("Expected coroutine cancellation") }
            catch (_: CancellationException) { }
            check(operation.isCancelled)
            check(fixture.command("closed") == "closed")
            check(fixture.command("count") == paid) { "Cancellation sent another request" }
            client.close()
        }
    }
}

// Feature: closing a client cancels active collection and its suspended producer.
private suspend fun clientClose() = coroutineScope {
    val entered = CompletableDeferred<Unit>()
    val stopped = CompletableDeferred<Unit>()
    val client = ThinkThen { backend = Backend.STUB }
    try {
        val operation = async {
            client.decideStream("Ready?", flow<String> {
                try { entered.complete(Unit); awaitCancellation() }
                finally { stopped.complete(Unit) }
            }).collect()
        }
        entered.await()
        client.close()
        try { operation.await(); error("Expected client-close cancellation") }
        catch (_: CancellationException) { }
        stopped.await()
        client.close()
    } finally { client.close() }
}

// Feature: cold flows create independent calls, and cancelling one leaves another usable.
private suspend fun independentCollections() = coroutineScope {
    ThinkThen { backend = Backend.STUB; batch = 1 }.use { client ->
        var collections = 0
        val entered = CompletableDeferred<Unit>()
        val release = CompletableDeferred<Unit>()
        val rows = client.decideStream("Ready?", flow {
            collections++
            emit("alpha")
            emit("beta")
        })
        check(collections == 0)
        val first = async { rows.onEach { entered.complete(Unit); release.await() }.toList() }
        entered.await()
        val other = rows.toList()
        check(other.size == 2 && other.map { it.position } == listOf(1L, 2L))
        first.cancelAndJoin()
        check(first.isCancelled && collections == 2)
        check(rows.toList() == other)
        check(collections == 3)
    }
}

// Unknown sources keep rows and original objects while the engine chooses bounded packing.
private suspend fun remoteRows(directory: Path) {
    for(name in listOf("decide-precision.json","filter-rows.json","rank-top-failures.json")) {
        val sample = Json.parseToJsonElement(Files.readString(directory.resolve(name))).jsonObject
        val request = sample.required("request").jsonObject
        val question = request.required("question").jsonObject
        val records = request.required("records").jsonArray.toList()
        for(selected in listOf(Backend.SYSTEMONE,Backend.OPENAI)) Fixture.case(directory.resolve(name)).use { fixture ->
            ThinkThen {
                backend = selected; url = fixture.url; apiKey = ApiKey("loopback-only")
                model = "fixture-model"; batch = 1; retry = RetryPolicy(0,0.milliseconds,10000.milliseconds)
            }.use { client ->
                val expected = sample.required("expected").jsonArray
                when(question.required("function").jsonPrimitive.content) {
                    "decide" -> {
                        val rows = client.decideStream(question.required("question").jsonPrimitive.content,records.asFlow(),question.threshold(),question.pointer()).toList()
                        check(rows.size == expected.size)
                        rows.forEachIndexed { index,row -> assertRow(row,expected[index].jsonObject,selected,::JsonPrimitive,{ error("No detail") }) }
                    }
                    "filter" -> {
                        val kept = mutableListOf<JsonElement>()
                        val wanted = expected.filter { it.jsonObject["answer"] == JsonPrimitive(true) }.map { records[it.jsonObject.required("position").jsonPrimitive.int - 1] }
                        val failed = expected.filter { it.jsonObject["status"] == JsonPrimitive("failed") }
                        try {
                            client.filter(question.required("question").jsonPrimitive.content, records.asFlow(), question.cut(), question.pointer()).toList(kept)
                            check(failed.isEmpty())
                        } catch (failure: FailedException) {
                            check(failure.rows.size == failed.size)
                            failure.rows.zip(failed).forEach { (row, expectedRow) ->
                                assertRow(row, expectedRow.jsonObject, selected, { error("Failed has no answer") }, { error("No detail") })
                                check(row.item === records[(row.position - 1).toInt()])
                            }
                        }
                        check(kept == wanted && kept.indices.all { kept[it] === wanted[it] })
                    }
                    "rank" -> {
                        val rows = client.rank(question.required("question").jsonPrimitive.content,records.asFlow(),question.strings("levels"),question["top"]?.jsonPrimitive?.int,question.pointer()).toList()
                        check(rows.size == expected.size)
                        rows.forEachIndexed { index,item ->
                            check(item.item === records[(item.position-1L).toInt()]) { "RankQuestion item ${item.item} differs from its input" }
                            assertRow(item,expected[index].jsonObject,selected,::JsonPrimitive,{ contractValue(it) })
                        }
                    }
                }
                check(fixture.command("count").toInt() in 1..records.size)
            }
        }
    }
}

// Feature: rank retains original objects in rank order without deserializing a copy.
private suspend fun rankObjects(directory: Path) {
    val tickets = listOf(RankTicket(1,"a"),RankTicket(2,"b"),RankTicket(3,"c"))
    val levels = listOf("low","high")
    val body = Pointer("/body")
    Fixture.case(directory.resolve("rank-top-failures.json")).use { fixture ->
        ThinkThen {
            backend = Backend.OPENAI; url = fixture.url; apiKey = ApiKey("loopback-only")
            model = "fixture-model"; batch = 1; retry = RetryPolicy(0,0.milliseconds,10000.milliseconds)
        }.use { client ->
            val ranked: List<Row<Long, RankTicket>> = client.rank("How much?",tickets,levels,field = body).toList()
            check(ranked.map { it.position } == listOf(2L,1L,3L) && ranked.map { it.answer() } == listOf(1L,2L,3L))
            ranked.forEach { item ->
                val input = tickets[(item.position-1L).toInt()]
                check(item.item === input) { "RankQuestion item ${item.item} is not the original $input" }
            }

        }
    }
    val invalid = RankTicket(4,"\uD800")
    val failing = listOf(tickets[0],null,invalid)
    ThinkThen { backend = Backend.STUB; batch = 1 }.use { client ->
        for(ranks in listOf(client.rank("How much?",failing,levels,top = 1),client.rank("How much?",failing.asFlow(),levels,top = 1))) {
            val failed = ranks.toList().filter { it is Row.Failed }.associate { it.position to it.item }
            check(failed.size == 2 && failed[2L] == null && failed[3L] === invalid)
        }
    }
}

// Feature: unconfined collection cancellation releases a retained input/readiness wait and its producer.
private suspend fun unconfinedReadinessCancellation(mode: String, backend: Backend) = coroutineScope {
    val waiting = CompletableDeferred<Unit>()
    val stopped = CompletableDeferred<Unit>()
    Fixture.held(mode).use { fixture ->
        ThinkThen { this.backend = backend; url = fixture.url; apiKey = ApiKey("loopback-only"); batch = 1; retry = RetryPolicy(0, 0.milliseconds, 60000.milliseconds) }.use { client ->
            val operation = async(Dispatchers.Unconfined) {
                client.decideStream("Ready?", flow<String> {
                    try { emit("alpha"); waiting.complete(Unit); awaitCancellation() }
                    finally { stopped.complete(Unit) }
                }).collect()
            }
            waiting.await()
            check(fixture.command("arrived") == "arrived")
            operation.cancel()
            try { operation.await(); error("Unconfined collection ignored cancellation") }
            catch (_: CancellationException) { }
            stopped.await()
            check(operation.isCancelled && fixture.command("closed") == "closed")
        }
    }
}

// Feature: a retained top-ranked result owns its original after the call closes.
private fun rankMemory() {
    val command = listOf(Path.of(System.getProperty("java.home"),"bin","java").toString(),"-Duser.home=${System.getProperty("user.home")}",
        "-Xmx64m","-XX:+ExitOnOutOfMemoryError","--enable-native-access=ALL-UNNAMED","-cp",System.getProperty("java.class.path"),"consumer.RankMemoryCasesKt")
    check(ProcessBuilder(command).inheritIO().start().waitFor() == 0) { "Kotlin rank memory case failed" }
}

// Feature: the native bridge returns to the caller's dispatcher after a suspended native result.
private suspend fun callerDispatcher() {
    java.util.concurrent.Executors.newSingleThreadExecutor().asCoroutineDispatcher().use { dispatcher ->
        withContext(dispatcher) {
            val thread = Thread.currentThread()
            ThinkThen { backend = Backend.STUB }.use { client ->
                check(client.decide("Ready?", "text").isAnswered)
                check(Thread.currentThread() === thread)
                client.decideStream("Ready?", flowOf("text")).collect { check(Thread.currentThread() === thread) }
            }
        }
    }
}

// Feature: records the caller holds go to the library whole, so a collector that pauses pays for no extra batches.
private suspend fun heldRecordsFillEveryBatch() {
    Fixture.guide("yes").use { fixture ->
        ThinkThen { backend = Backend.SYSTEMONE; url = fixture.url; apiKey = ApiKey("loopback-only"); batch = 20; retry = RetryPolicy(0, 0.milliseconds, 60000.milliseconds) }.use { client ->
            var read = 0
            client.decideStream("Ready?", List(200) { "record $it" }).collect {
                // Longer than the library's idle wait for more input.
                if (read++ % 20 == 0) delay(150)
            }
            check(read == 200) { "Held records lost rows: $read" }
            check(fixture.command("count") == "10") { "200 held records in batches of 20 made ${fixture.command("count")} requests" }
        }
    }
}

// Feature: a backend that refuses the whole call gives BackendException, not a failed record.
private suspend fun rejectedKeyIsBackend(directory: Path) {
    Fixture.case(directory.resolve("decide-rejected-key.json")).use { fixture ->
        ThinkThen { backend = Backend.SYSTEMONE; url = fixture.url; apiKey = ApiKey("loopback-only"); retry = RetryPolicy(0, 0.milliseconds, 60000.milliseconds) }.use { client ->
            try { client.decide("Ready?", "evidence"); error("A rejected key was answered") }
            catch (failure: BackendException) { check(failure.code == "backend.status" && failure.httpStatus == 401) { "$failure" } }
        }
    }
}

/** An audit of [count] answered rows, which the library runs to the end once it starts. */
internal fun auditRequest(source: Source, count: Int): JsonObject = buildJsonObject {
    put("operation", "audit")
    putJsonObject("manifest") {
        put("version", 1)
        putJsonObject("question") { put("function", "decide"); put("question", "Ready?") }
        put("name", JsonNull); put("question_identity", source.questionIdentity); put("function", "decide")
        put("backend", "stub"); put("model", source.model); put("input_representation", "text/v1"); put("offset_unit", "utf16")
        putJsonArray("expected_cases") { for (case in 1..count) add(case) }
    }
    putJsonArray("rows") {
        for (case in 1..count) addJsonObject {
            put("function", "decide"); put("position", case); put("id", case)
            putJsonObject("source") { put("question_identity", source.questionIdentity); put("backend", "stub"); put("model", source.model) }
            put("status", "answered"); put("answer", true); put("probability", 0.9)
        }
    }
    putJsonArray("key") {
        for (case in 1..count) addJsonObject { put("case_id", case); put("question_identity", source.questionIdentity); put("gold", case % 2 == 0) }
    }
}

// Feature: cancelling a Flow whose audit still runs leaves the collector's thread to other coroutines.
private suspend fun cancellingBusyAudit() = coroutineScope {
    ThinkThen { backend = Backend.STUB }.use { client ->
        val source = requireNotNull(client.decide("Ready?", "ready").source)
        val collector = launch { client.call(auditRequest(source, 100_000)).collect() }
        // The client counts the audit once it runs, after the request is read.
        val deadline = System.nanoTime() + 120_000_000_000L
        while (client.usage.activeCalls == 0UL) {
            check(collector.isActive) { "the read ended before the audit ran" }
            check(System.nanoTime() < deadline) { "the audit did not start in two minutes" }
            delay(5)
        }
        var longest = 0L
        val ticker = launch {
            var last = System.nanoTime()
            while (true) { delay(1); val now = System.nanoTime(); longest = maxOf(longest, now - last); last = now }
        }
        val begun = System.nanoTime()
        collector.cancelAndJoin()
        val took = System.nanoTime() - begun
        ticker.cancelAndJoin()
        println("cancelling a busy audit took ${took / 1_000_000} ms; another coroutine stalled ${longest / 1_000_000} ms")
        // The cancel wakes the read and the free returns at once, though the audit runs on.
        check(took < 500_000_000L) { "cancelling a busy audit waited ${took / 1_000_000} ms for it" }
        check(longest < 250_000_000L) { "Closing a busy audit held the collector's thread" }
    }
}

// A hang guard only: a case that waits for a row that cannot come fails here, not at the job's limit.
fun main(args: Array<String>) = runBlocking { withTimeout(60_000) { flowCases(args) } }

private suspend fun flowCases(args: Array<String>) {
    rejectedKeyIsBackend(Path.of(args.single()))
    cancellingBusyAudit()
    heldRecordsFillEveryBatch()
    rowsPerSecond()
    callerDispatcher()
    streamThreads()
    earlyStop()
    blockedInput()
    exceptionCleanup()
    for (backend in listOf(Backend.SYSTEMONE,Backend.OPENAI)) {
        nativeCancellation("headers", stream = false, backend = backend)
        nativeCancellation("body", stream = true, backend = backend)
        unconfinedReadinessCancellation("headers", backend)
        unconfinedReadinessCancellation("body", backend)
    }
    clientClose()
    independentCollections()
    remoteRows(Path.of(args.single()))
    rankObjects(Path.of(args.single()))
    rankMemory()
}
