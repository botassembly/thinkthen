.tt_restore <- function(original, selected) {
  attrs <- attributes(original)
  for (name in union(setdiff(names(attributes(selected)), "class"),
                     intersect(names(attrs), c("names", "row.names", "dim", "dimnames")))) {
    attrs[name] <- list(attr(selected, name))
  }
  attributes(selected) <- attrs
  selected
}

.tt_subset <- function(x, positions) {
  if (is.data.frame(x)) {
    selected <- x[positions, , drop = FALSE]
    for (column in seq_along(selected)) {
      selected[[column]] <- .tt_restore(x[[column]], selected[[column]])
    }
  } else {
    selected <- x[positions]
  }
  selected <- .tt_restore(x, selected)
  attr(selected, ".thinkthen_function") <- NULL
  # An index restored from the input describes the input's rows, not this subset's.
  if (inherits(selected, "data.table")) {
    attr(selected, "index") <- NULL
    selected <- data.table::setalloccol(selected)
  }
  selected
}

.tt_run <- function(x, function_name, question, options, client, name, .progress) {
  progress <- NULL
  on.exit(if (!is.null(progress)) cli::cli_progress_done(id = progress))
  force(question); force(options); force(name); force(.progress)
  if (is.null(client)) client <- .tt_state$client
  # Admit the question, and the columns a table of its results holds, before any record.
  admitted <- .tt_admit(list(operation = "question",
    question = .tt_definition(function_name, question, options),
    columns = names(.tt_metadata(list())), suffixes = .tt_entry_suffixes), client)
  definition <- jsonlite::fromJSON(admitted, simplifyVector = FALSE)
  size <- if (is.data.frame(x)) nrow(x) else length(x)
  # A filter asks for its kept and failed rows only; its declined records give no row.
  ask <- function(records) paste0('{"operation":"ask","question":', admitted,
    if (function_name == "filter") ',"kept_and_failed":true',
    if (!is.null(name)) paste0(',"name":', .tt_context_json(name, "usage.argument")),
    if (!is.null(records)) paste0(',"records":', records), "}")
  if (size == 0L) {
    # The library still judges the request, such as its name; with no client there is
    # nothing to send and no key to need.
    if (!is.null(client)) .tt_general(ask("[]"), .tt_pointer(client))
    result <- .tt_frame(list(), function_name, definition)
    if (function_name == "rank") attr(result, ".thinkthen_input_size") <- 0L
    result$item <- .tt_subset(x, integer())
    return(result)
  }
  if (is.null(client)) {
    .tt_state$client <- tt_client()
    client <- .tt_state$client
  }
  pointer <- .tt_pointer(client)
  records <- .tt_records(x)
  request <- ask(records$array)
  if (isTRUE(getOption("thinkthen.verbose"))) message("ThinkThen ", function_name, " started")
  if (isTRUE(.progress) && interactive()) progress <- cli::cli_progress_bar(total = size)
  rows <- vector("list", size)
  count <- 0L
  run <- function() .tt_general(request, pointer, records$each, function(json) {
    row <- jsonlite::fromJSON(json, simplifyVector = FALSE, bigint_as_char = TRUE)
    # The caller's own id value, which JSON numbers cannot always carry exactly.
    row["id"] <- list(if (is.null(row$id)) NULL else records$ids[[row$position]])
    # The row as the library gave it travels with its source, for printing and saving.
    attr(row$source, "json") <- json
    count <<- count + 1L
    rows[[count]] <<- row
    if (isTRUE(getOption("thinkthen.verbose")) && row$status == "failed") {
      message("ThinkThen failed at position ", row$position)
    }
    if (!is.null(progress)) cli::cli_progress_update(id = progress, inc = 1L)
  })
  # A filter's failed records end it with one error, after their rows, which R reports itself.
  if (function_name == "filter") tryCatch(run(), thinkthen_failed = function(error) NULL) else run()
  result <- .tt_frame(rows[seq_len(count)], function_name, definition)
  if (function_name == "rank") attr(result, ".thinkthen_input_size") <- size
  result$item <- .tt_subset(x, result$position)
  result
}

.tt_domain <- function(value, supplied, question) {
  typed <- inherits(question, "tt_question")
  if (supplied && typed) .tt_layer_error("usage.argument")
  if (supplied) value else NULL
}

# Details expose states; a plain column reports missing answers only after all rows finish.
.tt_call <- function(x, verb, question, options, client, name, .progress, details, errors) {
  errors <- .tt_errors(errors)
  if (!is.logical(details) || length(details) != 1L || is.na(details)) {
    .tt_layer_error("usage.argument")
  }
  rows <- .tt_run(x, verb, question, options, client, name, .progress)
  if (details) rows else tt_answer(rows, errors = errors)
}

#' Return logical answers, or a details table carrying every state.
#' @rdname tt_decide
#' @export
tt_decide <- function(x, question, ..., threshold = NULL, yes_means = NULL, no_means = NULL,
                      field = NULL, client = NULL, .progress = TRUE, name = NULL,
                      details = FALSE, errors = "error") {
  .tt_call(x, "decide", question, .tt_options(threshold = threshold, yes_means = yes_means,
    no_means = no_means, field = field, .dots = .tt_dots(...)), client, name, .progress, details, errors)
}

#' Return a factor whose levels are the question's choices.
#' @rdname tt_decide
#' @export
tt_choose <- function(x, question, choices, ..., descriptions = NULL, threshold = NULL,
                      field = NULL, client = NULL, .progress = TRUE, name = NULL,
                      details = FALSE, errors = "error") {
  domain <- .tt_domain(choices, !missing(choices), question)
  .tt_call(x, "choose", question, .tt_options(choices = domain, descriptions = descriptions,
    threshold = threshold, field = field, .dots = .tt_dots(...)),
    client, name, .progress, details, errors)
}

#' Return one factor of matching labels per record.
#' @rdname tt_decide
#' @export
tt_tag <- function(x, question, labels, ..., descriptions = NULL, threshold = NULL,
                   field = NULL, client = NULL, .progress = TRUE, name = NULL,
                   details = FALSE, errors = "error") {
  domain <- .tt_domain(labels, !missing(labels), question)
  .tt_call(x, "tag", question, .tt_options(labels = domain, descriptions = descriptions,
    threshold = threshold, field = field, .dots = .tt_dots(...)),
    client, name, .progress, details, errors)
}

#' Return positions along the supplied scale.
#' @rdname tt_decide
#' @export
tt_score <- function(x, question, levels, ..., descriptions = NULL, field = NULL,
                     client = NULL, .progress = TRUE, name = NULL,
                     details = FALSE, errors = "error") {
  domain <- .tt_domain(levels, !missing(levels), question)
  .tt_call(x, "score", question, .tt_options(levels = domain, descriptions = descriptions,
    field = field, .dots = .tt_dots(...)), client, name, .progress, details, errors)
}

#' Return kept original records, reporting failures after every record is judged.
#' @rdname tt_decide
#' @export
tt_filter <- function(x, question, ..., threshold = NULL, yes_means = NULL, no_means = NULL,
                      field = NULL, client = NULL, .progress = TRUE, name = NULL) {
  rows <- .tt_run(x, "filter", question,
    .tt_options(threshold = threshold, yes_means = yes_means, no_means = no_means,
      field = field, .dots = .tt_dots(...)), client, name, .progress)
  kept <- .tt_subset(x, rows$position[rows$status != "failed"])
  failures <- .tt_failure_table(rows)
  if (nrow(failures)) .tt_failed(failures, rows, "error", kept, rlang::current_env(), kept = kept)
  kept
}

#' Return input-aligned ranks, or rank-ordered details with the caller's records.
#' @rdname tt_decide
#' @export
tt_rank <- function(x, question, levels, ..., descriptions = NULL, top = NULL,
                    field = NULL, client = NULL, .progress = TRUE, name = NULL,
                    details = FALSE, errors = "error") {
  domain <- .tt_domain(levels, !missing(levels), question)
  .tt_call(x, "rank", question, .tt_options(levels = domain, descriptions = descriptions,
    top = top, field = field, .dots = .tt_dots(...)), client, name, .progress, details, errors)
}

#' Return spans, including an empty answered span when no line answers.
#' @rdname tt_decide
#' @export
tt_find <- function(x, question, ..., threshold = NULL, field = NULL, client = NULL,
                    .progress = TRUE, name = NULL, details = FALSE, errors = "error") {
  .tt_call(x, "find", question, .tt_options(threshold = threshold, field = field,
    .dots = .tt_dots(...)), client, name, .progress, details, errors)
}

#' Return one typed answer column per named question.
#' @rdname tt_decide
#' @export
tt_annotate <- function(x, questions, ..., field = NULL, client = NULL, .progress = TRUE,
                        name = NULL, details = FALSE, errors = "error") {
  .tt_call(x, "annotate", questions, .tt_options(field = field, .dots = .tt_dots(...)),
    client, name, .progress, details, errors)
}

#' Return one set of names per record.
#' @rdname tt_decide
#' @export
tt_recognize <- function(x, kinds, ..., threshold = NULL, field = NULL, client = NULL,
                         .progress = TRUE, name = NULL, details = FALSE, errors = "error") {
  if (missing(kinds)) kinds <- NULL
  .tt_call(x, "recognize", kinds, .tt_options(threshold = threshold, field = field,
    .dots = .tt_dots(...)), client, name, .progress, details, errors)
}

#' Return one set of relations per record.
#' @rdname tt_decide
#' @export
tt_relate <- function(x, rules, ..., threshold = NULL, field = NULL, client = NULL,
                      .progress = TRUE, name = NULL, details = FALSE, errors = "error") {
  if (missing(rules)) rules <- NULL
  .tt_call(x, "relate", rules, .tt_options(threshold = threshold, field = field,
    .dots = .tt_dots(...)), client, name, .progress, details, errors)
}
