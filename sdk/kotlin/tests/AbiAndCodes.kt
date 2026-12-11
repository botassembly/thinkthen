package consumer

import dev.thinkthen.kotlin.*
import kotlinx.coroutines.runBlocking

/** A packaged library of another interface version is refused when the client opens; a compatible one answers. */
fun main(args: Array<String>) = runBlocking {
    check(args.first() == "abi") { "Expected abi BOOLEAN" }
    val accept = args[1].toBooleanStrict()
    try {
        ThinkThen { backend = Backend.STUB }.use { client ->
            check(accept) { "Accepted incompatible engine ABI" }
            check(client.decide("Ready?", "alpha") !is Row.Failed)
        }
    } catch (failure: SetupException) { if (accept) throw failure; check(failure.code == "usage.abi") }
}
