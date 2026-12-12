.tt_result <- function(rows) {
  producer <- attr(rows, ".thinkthen_function", exact = TRUE)
  if (!inherits(rows, "tt_details") || !is.character(producer) || length(producer) != 1L || is.na(producer)) {
    .tt_layer_error("usage.argument")
  }
  producer
}

#' Project typed answers from rows, keeping rank answers aligned to input positions.
#'
#' @rdname tt_answer
#' @export
tt_answer <- function(rows, errors = "error") {
  producer <- .tt_result(rows)
  errors <- .tt_errors(errors)
  answers <- if (producer == "annotate") {
    .tt_annotation_answers(rows)
  } else if (producer == "rank") {
    size <- attr(rows, ".thinkthen_input_size", exact = TRUE)
    if (is.null(size)) size <- max(c(0, rows$position))
    rows$answer[match(seq_len(size), rows$position)]
  } else {
    rows$answer
  }
  .tt_report(rows, errors, answers)
}

#' List the failures of an errors = "na" result or of any result rows.
#'
#' @rdname tt_failures
#' @export
tt_failures <- function(x) {
  if (inherits(x, "tt_details")) return(.tt_failure_table(x))
  failures <- attr(x, ".thinkthen_failures", exact = TRUE)
  if (is.null(failures)) .tt_failure_table(.tt_frame(list(), "decide")) else failures
}

#' Attach outcome columns by position to a copy of the original data frame.
#'
#' @rdname tt_answer
#' @export
tt_bind <- function(data, rows, prefix) {
  producer <- .tt_result(rows)
  if (!is.data.frame(data) || (producer != "annotate" &&
      (missing(prefix) || !is.character(prefix) || length(prefix) != 1L || is.na(prefix) || !nzchar(prefix))) ||
      nrow(data) != nrow(rows) ||
      !setequal(rows$position, seq_len(nrow(data))) || anyDuplicated(rows$position)) {
    .tt_layer_error("usage.argument")
  }
  allowed <- any(vapply(list("data.frame", c("tbl_df", "tbl", "data.frame"),
    c("grouped_df", "tbl_df", "tbl", "data.frame"), c("data.table", "data.frame")),
    function(classes) identical(class(data), classes), logical(1)))
  if (!allowed) .tt_layer_error("usage.argument")
  order <- match(seq_len(nrow(data)), rows$position)
  if (producer == "annotate") {
    names <- names(attr(rows, ".thinkthen_children", exact = TRUE))
    selected <- unlist(lapply(names, function(name) c(name, paste0(name, .tt_entry_suffixes))), use.names = FALSE)
    columns <- lapply(rows[selected], function(value) value[order])
  } else {
    columns <- as.list(tibble::as_tibble(rows[order, ]))
    columns <- columns[setdiff(names(columns), c("position", "id", "item", "kept"))]
    names(columns) <- paste0(prefix, "_", names(columns))
  }
  if (anyDuplicated(names(columns)) || any(names(columns) %in% names(data))) .tt_layer_error("usage.argument")
  if (inherits(data, "data.table")) {
    result <- data.table::copy(data)
    for (name in names(columns)) data.table::set(result, j = name, value = columns[[name]])
    return(result)
  }
  attrs <- attributes(data)
  attrs$names <- c(names(data), names(columns))
  result <- c(unclass(data), columns)
  attributes(result) <- attrs
  if (inherits(data, "grouped_df")) result <- dplyr::dplyr_reconstruct(result, data)
  result
}

.tt_errors <- function(errors) {
  if (!is.character(errors) || length(errors) != 1L || is.na(errors) || !errors %in% c("error", "na")) {
    .tt_layer_error("usage.argument")
  }
  errors
}

# One line per record whose row, or, in an answered form, whose first entry in the admitted
# question map's engine UTF-8 name order, has this status; each line reads that row or entry.
.tt_missing_table <- function(rows, status) {
  verb <- .tt_result(rows)
  children <- attr(rows, ".thinkthen_children", exact = TRUE)
  picked <- Filter(Negate(is.null), lapply(order(rows$position), function(i) {
    if (isTRUE(rows$status[i] == status)) return(list(owner = i, question = NA_character_, verb = verb, prefix = ""))
    if (verb != "annotate" || !isTRUE(rows$status[i] == "answered")) return(NULL)
    for (name in names(children)) if (isTRUE(rows[[paste0(name, "_status")]][i] == status)) {
      return(list(owner = i, question = name, verb = children[[name]][["function"]], prefix = paste0(name, "_")))
    }
    NULL
  }))
  owners <- vapply(picked, `[[`, integer(1), "owner")
  field <- function(name, type) vapply(picked, function(p) rows[[paste0(p$prefix, name)]][p$owner], type)
  result <- tibble::tibble(
    position = rows$position[owners], id = rows$id[owners],
    `function` = vapply(picked, `[[`, character(1), "verb"), question = vapply(picked, `[[`, character(1), "question"),
    status = factor(rep(status, length(owners)), levels = .tt_statuses),
    probability = field("probability", double(1)), source = rows$source[owners],
    error_code = field("error_code", character(1)), error_message = field("error_message", character(1)),
    error_http_status = field("error_http_status", integer(1)))
  result$item <- .tt_subset(rows$item, owners)
  result
}

.tt_failure_table <- function(rows) .tt_missing_table(rows, "failed")

# One failed condition, or with errors = "na" one warning, for the failures of `rows`. Each
# line is the library's text for the failed row, or for a form's failed entry.
.tt_failed <- function(failures, rows, errors, value, call, ...) {
  owners <- match(failures$position, rows$position)
  lines <- vapply(seq_along(owners), function(i) {
    json <- attr(rows$source[[owners[[i]]]], "json", exact = TRUE)
    entry <- failures$question[[i]]
    if (!is.na(entry)) json <- .tt_json(jsonlite::fromJSON(json, simplifyVector = FALSE)$answer[[entry]])
    .tt_printed(json)
  }, character(1))
  fields <- list(code = failures$error_code[[1]],
    http_status = if (is.na(failures$error_http_status[[1]])) NULL else failures$error_http_status[[1]],
    rows = failures, ...)
  if (errors == "error") {
    rlang::abort(paste(lines, collapse = "\n"), class = c("thinkthen_failed", "thinkthen_no_answer", "thinkthen_error"),
      !!!fields, call = call)
  }
  rlang::warn(paste(lines, collapse = "\n"), class = "thinkthen_record_warning", !!!fields)
  attr(value, ".thinkthen_failures") <- failures
  value
}

# Report once after the collection; unsure is a quiet condition, never an error.
.tt_report <- function(rows, errors, value) {
  failures <- .tt_failure_table(rows)
  if (nrow(failures)) value <- .tt_failed(failures, rows, errors, value, rlang::caller_env(), outcomes = rows)
  unsure <- .tt_missing_table(rows, "unsure")
  if (nrow(unsure)) {
    signalCondition(structure(list(message = "unsure", call = NULL, rows = unsure, outcomes = rows),
      class = c("thinkthen_unsure", "thinkthen_no_answer", "condition")))
  }
  value
}

.tt_annotation_answers <- function(rows) {
  children <- names(attr(rows, ".thinkthen_children", exact = TRUE))
  tibble::new_tibble(setNames(lapply(children, function(name) rows[[name]]), children), nrow = nrow(rows))
}
