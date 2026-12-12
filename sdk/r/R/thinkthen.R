.tt_state <- new.env(parent = emptyenv())

# Raise the library's error JSON as a condition of its class. An error carrying a `failed`
# list, from a filter's kept view, is R's failed condition with those rows, whatever its class.
.tt_raise <- function(json) {
  error <- jsonlite::fromJSON(json, simplifyVector = FALSE, bigint_as_char = TRUE)
  if (!is.null(error$failed)) {
    lines <- vapply(error$failed, function(row) .tt_printed(.tt_json(row)), character(1))
    rlang::abort(if (length(lines)) paste(lines, collapse = "\n") else error$message,
      class = c("thinkthen_failed", "thinkthen_no_answer", "thinkthen_error"),
      code = error$code, http_status = error$http_status, rows = error$failed, call = NULL)
  }
  rlang::abort(error$message,
    class = c(paste0("thinkthen_", error$class, "_error"), "thinkthen_error"),
    code = error$code, http_status = error$http_status, call = NULL,
    trace = rlang::trace_back(bottom = globalenv()))
}

# A result row's text, or a form entry's, as the library prints it from its JSON.
.tt_printed <- function(json) .tt_value(.Call(C_tt_row_string, json))

# The JSON a native step gave, or its error raised.
.tt_value <- function(step) {
  if (step$status < 0L) .tt_raise(step$json)
  step$json
}

# Raise the standard error R raises itself, worded by the library, or as the library words
# the case at a layer site.
.tt_layer_error <- function(code, function_name = NULL, site = NULL) {
  request <- list(code = code, language = "r")
  if (!is.null(function_name)) request[["function"]] <- function_name
  if (!is.null(site)) request$site <- site
  .tt_raise(.Call(C_tt_layer_error, .tt_json(request))$json)
}

# Run one general request. Records beyond the request's own are sent as the call asks for
# them; NA is a record R cannot write. Each result goes to `each`, or all are returned.
.tt_general <- function(request, client = NULL, records = character(), each = NULL) {
  call <- .tt_value(.Call(C_tt_general_open, client, request))
  on.exit(.Call(C_tt_general_close, call))
  results <- list()
  sent <- 0L
  repeat {
    step <- .Call(C_tt_general_next, call)
    if (step$status == 0L) {
      if (is.null(each)) results[[length(results) + 1L]] <- step$json else each(step$json)
    } else if (step$status == 2L) {
      if (sent < length(records)) {
        sent <- sent + 1L
        .tt_value(.Call(C_tt_general_send, call, records[sent]))
      } else .Call(C_tt_general_end_input, call)
    } else if (step$status == 1L) {
      return(results)
    } else .tt_raise(step$json)
  }
}

# One operation's one result, from a request R writes as JSON.
.tt_operation <- function(request, client, code = "usage.question") {
  .tt_general(.tt_context_json(request, code), .tt_pointer(client))[[1]]
}

# Question and toolbox admission need no backend. Without a caller's client the request
# names R, so the library words its hints for R.
.tt_admit <- function(request, client = NULL) {
  if (!is.null(client)) return(.tt_operation(request, client))
  request$language <- "r"
  .tt_general(.tt_context_json(request, "usage.question"))[[1]]
}

# The backend names this library takes, as describe lists them.
.tt_backends <- function() {
  if (is.null(.tt_state$backends)) {
    described <- jsonlite::fromJSON(.tt_admit(list(operation = "describe")), simplifyVector = FALSE)
    .tt_state$backends <- unlist(described$backends)
  }
  .tt_state$backends
}

#' Run any operation the library offers, from a request naming it.
#'
#' Use it for operations R has no function of its own for, such as
#' `list(operation = "describe")`. Each result comes back as plain R lists.
#'
#' @param request A named list naming `operation`, written as one JSON object. A vector of
#'   length one is written as a single value; wrap it in `list()` for a JSON array of one.
#'   A [tt_id_integer()] is written as the exact JSON integer.
#' @param client A client from [tt_client()], or `NULL` for none.
#' @return A list with one element per result. An integer past 2^53, which a double would
#'   round, comes back as a [tt_id_integer()], so it goes back into a request unchanged.
#' @export
tt_call <- function(request, client = NULL) {
  force(request)
  json <- .tt_conversion("usage.argument", {
    if (!.tt_json_finite(request)) .tt_layer_error("usage.argument")
    .tt_json(.tt_exact_ids(request), verbatim = TRUE)
  })
  lapply(.tt_general(json, .tt_pointer(client, allow_null = TRUE)), .tt_exact_result)
}

# A request's exact integer ids as JSON integers; any other value of class json is the
# caller's own text, written as a string.
.tt_exact_ids <- function(value) {
  if (inherits(value, "tt_id_integer")) {
    # Any other length is a JSON array, as for any vector.
    if (length(value) == 1L) return(.tt_id_json(value))
    return(lapply(seq_along(value), function(i) .tt_id_json(value[i])))
  }
  if (inherits(value, "json")) return(unclass(value))
  if (is.list(value) && !is.data.frame(value)) value[] <- lapply(value, .tt_exact_ids)
  value
}

# One result as R lists, with each integer past 2^53 an exact tt_id_integer. Such an integer
# has at least 16 digits, so a result without a run of 16 needs one parse.
.tt_exact_result <- function(json) {
  exact <- jsonlite::fromJSON(json, simplifyVector = FALSE, bigint_as_char = TRUE)
  if (!grepl("[0-9]{16}", json)) return(exact)
  .tt_big_integers(exact, jsonlite::fromJSON(json, simplifyVector = FALSE))
}

# Where the exact parse gave text and the rounding parse a number, the JSON held an integer.
.tt_big_integers <- function(exact, rough) {
  if (is.character(exact) && is.numeric(rough)) return(tt_id_integer(exact))
  if (is.list(exact)) {
    for (i in seq_along(exact)) {
      if (!is.null(exact[[i]])) exact[[i]] <- .tt_big_integers(exact[[i]], rough[[i]])
    }
  }
  exact
}

.tt_dots <- function(...) {
  values <- rlang::enquos(..., .ignore_empty = "none")
  if (length(values) && (is.null(names(values)) || anyNA(names(values)) || any(!nzchar(names(values))))) {
    .tt_layer_error("usage.argument")
  }
  list(...)
}

# `verbatim` writes values of class json as they are: R's exact ids, never a caller's value.
.tt_json <- function(value, verbatim = FALSE) {
  as.character(jsonlite::toJSON(value, auto_unbox = TRUE, null = "null", na = "null",
                                digits = I(17), force = FALSE, json_verbatim = verbatim))
}

# Configuration cannot use JSON null as a replacement for a missing or nonfinite R value.
.tt_json_finite <- function(value) {
  if (anyNA(names(value))) return(FALSE)
  if (is.list(value)) return(all(vapply(unclass(value), .tt_json_finite, logical(1))))
  if (is.atomic(value)) {
    value <- unclass(value)
    return(!anyNA(value) && (!is.numeric(value) || all(is.finite(value))))
  }
  TRUE
}

# Run code; an R failure to write a value becomes the library's error for `code`.
.tt_conversion <- function(code, expr) {
  tryCatch(force(expr), error = function(error) {
    if (inherits(error, "thinkthen_error")) stop(error)
    .tt_layer_error(code)
  })
}

.tt_context_json <- function(value, code) {
  force(value)
  .tt_conversion(code, {
    if (!.tt_json_finite(value)) .tt_layer_error(code)
    .tt_json(value)
  })
}

.tt_options <- function(..., .dots = list()) {
  values <- list(...)
  c(values[!vapply(values, is.null, logical(1))], .dots)
}

#' Create an engine client; an omitted backend is chosen by the library, as the command does.
#'
#' @rdname tt_client
#' @export
tt_client <- function(backend = NULL, ..., api_key = NULL, url = NULL,
                      model = NULL, batch = NULL, max_requests = NULL, retry = NULL) {
  dots <- .tt_dots(...)
  force(backend); force(api_key); force(url); force(model); force(batch); force(max_requests); force(retry)
  # JSON numbers past 2^53 would lose digits.
  if (is.numeric(max_requests) && any(abs(max_requests) > 9007199254740991, na.rm = TRUE)) .tt_layer_error("usage.settings")
  if (inherits(retry, "tt_retry")) retry <- .tt_snapshot_value(retry)
  settings <- .tt_options(backend = backend, api_key = api_key, url = url,
                          model = model, batch = batch, max_requests = max_requests, retry = retry, .dots = dots)
  if (!length(settings)) settings <- structure(list(), names = character())
  options <- .tt_context_json(list(language = "r", offsets = "code_points_inclusive", settings = settings),
                              "usage.settings")
  client <- new.env(parent = emptyenv())
  client$pointer <- .tt_value(.Call(C_tt_client_open, options))
  class(client) <- "tt_client"
  client
}

print.tt_client <- function(x, ...) { cat("<tt_client>\n"); invisible(x) }

# The open client's native handle; NULL only where an operation needs no client.
.tt_pointer <- function(client, allow_null = FALSE) {
  if (is.null(client) && allow_null) return(NULL)
  if (!inherits(client, "tt_client")) .tt_layer_error("usage.argument")
  if (is.null(client$pointer)) .tt_layer_error("usage.closed")
  client$pointer
}

#' Copy cumulative client usage, including unresolved work in an early snapshot.
#'
#' @rdname tt_client
#' @export
tt_usage <- function(client) {
  json <- if (inherits(client, "tt_client") && !is.null(client$usage)) client$usage else {
    .tt_operation(list(operation = "usage"), client)
  }
  jsonlite::fromJSON(json, simplifyVector = FALSE, bigint_as_char = TRUE)
}

#' Release a client; repeated close is safe and scoped defaults borrow clients.
#'
#' @rdname tt_client
#' @export
tt_close <- function(client) {
  if (inherits(client, "tt_client") && !is.null(client$pointer)) {
    client$usage <- .tt_operation(list(operation = "usage", settled = TRUE), client)
    .Call(C_tt_client_close, client$pointer)
    client$pointer <- NULL
  }
  invisible(NULL)
}

#' Set a scoped default and restore the previous client on normal or exceptional exit.
#'
#' @rdname tt_client
#' @export
local_tt_client <- function(client, .env = parent.frame()) {
  previous <- .tt_state$client
  .tt_state$client <- client
  withr::defer(.tt_state$client <- previous, envir = .env)
  invisible(client)
}

#' Evaluate an expression with a borrowed default client, then restore the previous default.
#'
#' @rdname tt_client
#' @export
with_tt_client <- function(client, code) {
  previous <- .tt_state$client
  on.exit(.tt_state$client <- previous)
  .tt_state$client <- client
  force(code)
}

#' Keep retry settings for a client; the library checks them when the client opens.
#'
#' @rdname tt_client
#' @export
tt_retry <- function(..., max_retries = NULL, initial_backoff_ms = NULL,
                     attempt_timeout_ms = NULL) {
  dots <- .tt_dots(...)
  retry <- .tt_options(max_retries = max_retries, initial_backoff_ms = initial_backoff_ms,
                       attempt_timeout_ms = attempt_timeout_ms, .dots = dots)
  if (!length(retry)) retry <- structure(list(), names = character())
  .tt_snapshot(.tt_context_json(retry, "usage.settings"), "tt_retry")
}
