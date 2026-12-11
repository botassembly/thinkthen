package consumer

import dev.thinkthen.kotlin.*
import kotlinx.coroutines.runBlocking
import kotlinx.serialization.json.Json
import kotlin.time.Duration
import kotlin.time.Duration.Companion.nanoseconds
import kotlin.time.Duration.Companion.milliseconds

fun main() = runBlocking {
    ThinkThen { backend = Backend.STUB; maxRequests = ULong.MAX_VALUE }.use { client ->
        check(client.settings.saved().contains("\"max_requests\":18446744073709551615"))
    }
    engineSettingsErrors()
    detailStrings()
    usageOwnership()
}

// Feature: host durations reach engine settings admission without Kotlin validation.
private fun engineSettingsErrors() {
    for (duration in listOf(1.nanoseconds, (-1).milliseconds, Duration.INFINITE)) {
        try {
            ThinkThen { backend = Backend.STUB; retry = RetryPolicy(0,duration,1000.milliseconds) }.close()
            error("Expected engine rejection")
        } catch (failure: UsageException) { check(failure.code == "usage.settings") { "$duration: ${failure.code}" } }
    }
}

// Feature: detail values show their immutable fields when printed.
private suspend fun detailStrings() {
    check(Json.decodeFromString(LevelDetail.serializer(), """{"levels":[0.25]}""").toString() == "LevelDetail(levels=[0.25])")
    check(Json.decodeFromString(RelationDetail.serializer(), """{"names":[],"pairs":[]}""").toString() == "RelationDetail(names=[], pairs=[])")
    check(Json.decodeFromString(PieceDetail.serializer(), """{"text":"a","start":0,"end":1,"tags":{"BEGIN":0.5}}""").toString() == "PieceDetail(span=Span(text=a, start=0, end=1), tags={BEGIN=0.5})")
    check(Json.decodeFromString(KindDetail.serializer(), """{"text":"a","start":0,"end":1,"kinds":{"person":0.75}}""").toString() == "KindDetail(text=a, start=0, end=1, kinds={person=0.75})")
    check(Json.decodeFromString(RecognizeDetail.serializer(), """{"pieces":[],"names":[]}""").toString() == "RecognizeDetail(pieces=[], names=[])")
    ThinkThen { backend = Backend.STUB }.use { client ->
        val row = client.choose("Which?", "alpha", listOf("yes", "no")) as Row.Answered
        check(row.detail.toString() == "LabelDetail(labels=${(row.detail as LabelDetail).labels})")
    }
}

// Feature: immutable usage snapshots survive client close without native ownership.
private suspend fun usageOwnership() {
    val client = ThinkThen { backend = Backend.STUB }
    client.decide("Ready?", "alpha")
    // Close waits for the call's work, which can stop a moment after its last row.
    client.close()
    val before = client.usage
    check(before.attempts == 0uL && before.inputTokens.reported == 0uL)
    client.close()
    check(client.usage == before)
    check(client.usage.activeCalls == 0uL)
}
