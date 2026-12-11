package dev.thinkthen.kotlin.internal

import dev.thinkthen.internal.GeneralClient
import dev.thinkthen.internal.NativeError
import dev.thinkthen.kotlin.*
import kotlinx.coroutines.CancellationException

/** The language the library words hints for. */
internal const val LANGUAGE: String = "kotlin"

/** Turn the library's error into Kotlin's exception for its class; a cancelled call is coroutines' [CancellationException]. */
internal fun NativeError.kotlin(): Exception {
    val error = RowError(code(), message.orEmpty(), httpStatus())
    return when (errorClass()) {
        "usage" -> UsageException(error, this)
        "setup" -> SetupException(error, this)
        "backend" -> BackendException(error, this)
        "record" -> FailedException(error, emptyList())
        "cancelled" -> CancellationException(error.message, CancelledException(error, this))
        else -> InternalException(error, this)
    }
}

/** Run a native operation and raise the library's errors as Kotlin's. */
internal inline fun <T> translateNative(operation: () -> T): T = try { operation() } catch (error: NativeError) { throw error.kotlin() }

/** The library's standard error for one the layer raises itself, such as usage.closed. */
internal fun layerError(code: String, function: String? = null): Exception = GeneralClient.layerError(code, LANGUAGE, function).kotlin()

/** The library's own error for a case it also refuses, at a site describe lists, with the form entry's name for a form site. */
internal fun siteError(code: String, site: String, name: String? = null): Exception = GeneralClient.siteError(code, LANGUAGE, site, name).kotlin()
