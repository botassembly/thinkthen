package consumer

import dev.thinkthen.kotlin.*
import kotlinx.coroutines.*
import kotlinx.coroutines.flow.*

// Feature: a Flow input that pauses between records gives every row in order and ends cleanly.
suspend fun streamThreads() {
    ThinkThen { backend = Backend.STUB; batch = 1 }.use { client ->
        val records = List(200) { "record $it" }
        val paused = records.asFlow().onEach { if (it.endsWith("0")) delay(1) }
        val rows = client.decideStream("Ready?", paused).toList()
        check(rows.map { it.item } == records) { "Flow input lost or reordered rows" }
        check(rows.map { it.position } == (1L..200L).toList()) { "Flow input rows lost their positions" }
        // Hold each first row until all streams are active, then complete all calls.
        coroutineScope {
            val release = CompletableDeferred<Unit>()
            var arrived = 0
            val streams = List(100) {
                async {
                    client.decideStream("Ready?", flowOf("alpha", "beta")).onEach {
                        if (++arrived == 100) release.complete(Unit)
                        release.await()
                    }.count()
                }
            }
            check(streams.awaitAll().all { it == 2 })
        }
    }
}

// Feature: rows per second over 20,000 stub records the caller holds.
suspend fun rowsPerSecond() {
    ThinkThen { backend = Backend.STUB }.use { client ->
        val records = List(20_000) { "alpha" }
        var best = 0.0
        repeat(3) {
            val start = System.nanoTime()
            check(client.decideStream("Ready?", records).count() == 20_000)
            best = maxOf(best, 20_000 / ((System.nanoTime() - start) / 1e9))
        }
        println("Kotlin rows per second (stub, best of 3, 20,000 rows): ${Math.round(best)}")
    }
}

fun main() = runBlocking { streamThreads() }
