# Every record is a host projection of an already admitted shared value.
.tt_record <- function(fields, class) vctrs::new_rcrd(fields, class = class)
.tt_span <- function(rows = list(), class = "tt_span") {
  fields <- list(text = .tt_scalar(rows, "text", NA_character_),
                 start = .tt_scalar(rows, "start", NA_real_, as.double),
                 end = .tt_scalar(rows, "end", NA_real_, as.double))
  if (class %in% c("tt_name", "tt_endpoint")) fields$kind <- .tt_scalar(rows, "kind", NA_character_)
  if (class == "tt_name") {
    fields$probability <- .tt_scalar(rows, "probability", NA_real_, as.double)
  }
  .tt_record(fields, class)
}
# The record classes' vctrs methods: each prints its text, relation or start, and two of one
# class combine as that class.
`$.tt_span` <- `$.tt_name` <- `$.tt_endpoint` <- `$.tt_relation` <- function(x, name) vctrs::field(x, name)
format.tt_span <- format.tt_name <- format.tt_endpoint <- format.tt_piece <- function(x, ...) vctrs::field(x, "text")
format.tt_relation <- format.tt_rule <- function(x, ...) vctrs::field(x, "relation")
format.tt_name_detail <- function(x, ...) as.character(vctrs::field(x, "start"))
vec_ptype_abbr.tt_span <- vec_ptype_abbr.tt_name <- vec_ptype_abbr.tt_endpoint <- vec_ptype_abbr.tt_relation <-
  vec_ptype_abbr.tt_piece <- vec_ptype_abbr.tt_name_detail <- vec_ptype_abbr.tt_rule <- function(x, ...) class(x)[[1]]
vec_ptype2.tt_span.tt_span <- vec_ptype2.tt_name.tt_name <- vec_ptype2.tt_endpoint.tt_endpoint <-
  vec_ptype2.tt_relation.tt_relation <- vec_ptype2.tt_piece.tt_piece <- vec_ptype2.tt_name_detail.tt_name_detail <-
  vec_ptype2.tt_rule.tt_rule <- vec_ptype2.tt_id_integer.tt_id_integer <- function(x, y, ...) vctrs::vec_slice(x, integer())
vec_cast.tt_span.tt_span <- vec_cast.tt_name.tt_name <- vec_cast.tt_endpoint.tt_endpoint <-
  vec_cast.tt_relation.tt_relation <- vec_cast.tt_piece.tt_piece <- vec_cast.tt_name_detail.tt_name_detail <-
  vec_cast.tt_rule.tt_rule <- vec_cast.tt_id_integer.tt_id_integer <- function(x, to, ...) x

.tt_relations <- function(rows = list()) {
  .tt_record(list(source = .tt_span(lapply(rows, `[[`, "source"), "tt_endpoint"),
                  target = .tt_span(lapply(rows, `[[`, "target"), "tt_endpoint"),
                  relation = .tt_scalar(rows, "relation", NA_character_),
                  probability = .tt_scalar(rows, "probability", NA_real_, as.double),
                  either = .tt_scalar(rows, "either", FALSE)), "tt_relation")
}

.tt_scalar <- function(rows, key, missing, convert = identity) {
  vapply(rows, function(row) {
    value <- row[[key]]
    if (is.null(value)) missing else convert(value)
  }, missing)
}

.tt_domain_names <- function(definition, field) {
  vapply(definition[[field]], function(value) {
    if (is.list(value)) value$name else value
  }, character(1))
}

.tt_answer_values <- function(rows, verb, definition = NULL) {
  switch(verb,
    decide = .tt_scalar(rows, "answer", NA), filter = .tt_scalar(rows, "answer", NA),
    choose = factor(.tt_scalar(rows, "answer", NA_character_),
      levels = .tt_domain_names(definition, "choices")),
    score = .tt_scalar(rows, "answer", NA_real_, as.double),
    rank = .tt_scalar(rows, "answer", NA_real_, as.double),
    tag = {
      domain <- .tt_domain_names(definition, "labels")
      vctrs::new_list_of(lapply(rows, function(row) {
        if (!identical(row$status, "answered")) NULL else {
          factor(as.character(unlist(row$answer, use.names = FALSE)), levels = domain)
        }
      }), ptype = factor(character(), levels = domain))
    },
    find = .tt_span(lapply(rows, function(row) {
      if (identical(row$status, "answered") && is.null(row$answer)) list(text = "") else row$answer
    })),
    recognize = vctrs::new_list_of(lapply(rows, function(row) {
      if (is.null(row$answer)) NULL else .tt_span(row$answer, "tt_name")
    }), ptype = .tt_span(class = "tt_name")),
    relate = vctrs::new_list_of(lapply(rows, function(row) {
      if (is.null(row$answer)) NULL else .tt_relations(row$answer)
    }), ptype = .tt_relations()))
}

.tt_named_double <- function(value) {
  result <- as.double(unlist(value, use.names = FALSE))
  names(result) <- names(value)
  result
}
.tt_detail_value <- function(detail, verb) {
  if (is.null(detail)) return(NULL)
  if (verb %in% c("choose", "tag")) detail$labels <- .tt_named_double(detail$labels)
  if (verb %in% c("score", "rank")) detail$levels <- as.double(unlist(detail$levels, use.names = FALSE))
  if (verb == "relate") {
    detail$names <- .tt_span(detail$names, "tt_name")
    detail$pairs <- .tt_relations(detail$pairs)
  }
  if (verb == "recognize") {
    # Each text piece with its tags' probabilities, and each candidate name with its kinds'.
    scored <- function(rows, key, class) .tt_record(setNames(list(
      .tt_scalar(rows, "text", NA_character_, as.character), .tt_scalar(rows, "start", NA_real_, as.double),
      .tt_scalar(rows, "end", NA_real_, as.double),
      vctrs::new_list_of(lapply(rows, function(row) .tt_named_double(row[[key]])), ptype = double())),
      c("text", "start", "end", key)), class)
    detail$pieces <- scored(detail$pieces, "tags", "tt_piece")
    detail$names <- scored(detail$names, "kinds", "tt_name_detail")
  }
  structure(detail, class = paste0("tt_", verb, "_detail"))
}

.tt_entry_suffixes <- c("_status", "_probability", "_error_code",
  "_error_message", "_error_http_status", "_detail")

# The levels of R's status factor; the backend factor's come from describe.
.tt_statuses <- c("answered", "unsure", "failed")

# The state columns of rows, or of a form's entries, in the order .tt_entry_suffixes names them.
.tt_states <- function(rows, verbs) {
  errors <- lapply(rows, `[[`, "error")
  list(status = factor(.tt_scalar(rows, "status", NA_character_), levels = .tt_statuses),
    probability = .tt_scalar(rows, "probability", NA_real_, as.double),
    error_code = .tt_scalar(errors, "code", NA_character_), error_message = .tt_scalar(errors, "message", NA_character_),
    error_http_status = .tt_scalar(errors, "http_status", NA_integer_, as.integer),
    detail = unname(Map(function(row, verb) .tt_detail_value(row$detail, verb), rows, verbs)))
}

.tt_metadata <- function(rows) {
  states <- .tt_states(rows, lapply(rows, `[[`, "function"))
  c(list(position = .tt_scalar(rows, "position", NA_real_, as.double), id = lapply(rows, `[[`, "id"),
         item = vector("list", length(rows))),
    states[c("status", "probability")],
    list(source = lapply(rows, function(row) {
      source <- row$source
      source$backend <- factor(source$backend, levels = .tt_backends())
      structure(source, class = "tt_source")
    })),
    states[c("error_code", "error_message", "error_http_status", "detail")])
}

.tt_form_columns <- function(rows, definitions) {
  columns <- list()
  for (name in names(definitions)) {
    verb <- definitions[[name]][["function"]]
    children <- lapply(rows, function(row) row$answer[[name]])
    columns[name] <- list(.tt_answer_values(children, verb, definitions[[name]]))
    columns[paste0(name, .tt_entry_suffixes)] <- .tt_states(children, rep(list(verb), length(children)))
  }
  columns
}

.tt_frame <- function(rows, verb, definition = NULL) {
  metadata <- .tt_metadata(rows)
  columns <- if (verb == "annotate") {
    .tt_form_columns(rows, definition$questions)
  } else list(answer = .tt_answer_values(rows, verb, definition))
  result <- tibble::new_tibble(c(metadata, columns), nrow = length(rows), class = "tt_details")
  attr(result, ".thinkthen_function") <- verb
  if (verb == "annotate") attr(result, ".thinkthen_children") <- definition$questions
  result
}

# Two details tables combine only when they come from the same function and form.
.tt_details_combine <- function(x, y, combine) {
  same <- function(name) identical(attr(x, name), attr(y, name))
  if (!identical(class(x), class(y)) || !same(".thinkthen_function") || !same(".thinkthen_children")) {
    .tt_layer_error("usage.argument")
  }
  out <- combine(tibble::as_tibble(x), tibble::as_tibble(y))
  class(out) <- class(x)
  attr(out, ".thinkthen_function") <- attr(x, ".thinkthen_function")
  attr(out, ".thinkthen_children") <- attr(x, ".thinkthen_children")
  out
}
vec_ptype2.tt_details.tt_details <- function(x, y, ...) .tt_details_combine(x, y, vctrs::vec_ptype2)
vec_cast.tt_details.tt_details <- function(x, to, ...) .tt_details_combine(x, to, vctrs::vec_cast)
