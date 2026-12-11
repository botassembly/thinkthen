# An exact integer id as decimal text; R has no 64-bit integer.
.tt_id_value <- function(decimal) {
  vctrs::new_rcrd(list(decimal = decimal), class = "tt_id_integer")
}

#' Represent an exact signed or unsigned integer identifier without double rounding.
#'
#' The library checks the range when a record carrying the id is sent.
#'
#' @rdname tt_id_integer
#' @export
tt_id_integer <- function(x) {
  # Only decimal digits can be written into a request as a JSON integer.
  if (!is.character(x) || any(!is.na(x) & !grepl("^-?[0-9]+$", x))) .tt_layer_error("usage.argument")
  # JSON writes no leading zeros, so "001" is 1.
  .tt_id_value(sub("^(-?)0+(?=[0-9])", "\\1", x, perl = TRUE))
}

format.tt_id_integer <- function(x, ...) vctrs::field(x, "decimal")
vec_ptype_abbr.tt_id_integer <- function(x, ...) "tt_id"
vec_ptype2.tt_id_integer.tt_id_integer <- function(x, y, ...) .tt_id_value(character())
vec_cast.tt_id_integer.tt_id_integer <- function(x, to, ...) x

# One id as the request carries it: exact integers and doubles as JSON numbers written
# verbatim, anything else as jsonlite writes it, for the library to admit or refuse.
# NA is an id R cannot write, so its record fails in its own row.
.tt_id_json <- function(id) {
  if (is.factor(id)) id <- as.character(id)
  if (inherits(id, "tt_id_integer")) {
    if (length(id) != 1L || is.na(id)) return(NA)
    return(structure(vctrs::field(id, "decimal"), class = "json"))
  }
  if (is.double(id) && length(id) == 1L && !is.object(id)) {
    if (!is.finite(id)) return(NA)
    # A double is a JSON float, so the library decides whether it is an exact integer.
    text <- sprintf("%.17g", id)
    if (!grepl("[.eE]", text)) text <- paste0(text, ".0")
    return(structure(text, class = "json"))
  }
  id
}

# The id a row gives back: the caller's value, with numbers as exact integer ids.
.tt_id_back <- function(id) {
  if (is.factor(id)) id <- as.character(id)
  if (inherits(id, "tt_id_integer") || is.character(id)) return(id)
  if (is.numeric(id) && length(id) == 1L && is.finite(id)) return(.tt_id_value(sprintf("%.0f", id)))
  NULL
}

# Records as the request takes them, in the request's own array. In an atomic vector a
# string is text and NA a missing record. A list or data frame row is one line of JSON;
# NA marks a record R cannot write.
.tt_records <- function(x) {
  if (is.atomic(x) && !is.data.frame(x)) {
    array <- .tt_conversion("record.invalid",
      as.character(jsonlite::toJSON(unname(x), na = "null", digits = I(17))))
    return(list(array = array, each = character(), ids = list()))
  }
  ids <- list()
  if (is.data.frame(x)) {
    values <- x
    if ("id" %in% names(x)) {
      ids <- lapply(seq_len(nrow(x)), function(i) x$id[[i]])
      values$id <- lapply(ids, .tt_id_json)
    }
    each <- tryCatch(.tt_lines(values), error = function(error) {
      # One row R cannot write must not fail its neighbours.
      vapply(seq_len(nrow(values)), function(i) {
        tryCatch(.tt_lines(values[i, , drop = FALSE]), error = function(error) NA_character_)
      }, character(1))
    })
    invalid <- vapply(values$id, function(id) identical(id, NA), logical(1))
  } else {
    # The caller's own `[[` reads each record, and its errors reach the caller.
    x <- lapply(seq_len(length(x)), function(position) x[[position]])
    each <- vapply(x, function(value) {
      # `[<-` keeps a null id, which the library refuses; `[[<-` would drop it.
      if (is.list(value) && "id" %in% names(value)) value["id"] <- list(.tt_id_json(value[["id"]]))
      if (is.list(value) && identical(value[["id"]], NA)) return(NA_character_)
      tryCatch(.tt_json(value, verbatim = TRUE), error = function(error) NA_character_)
    }, character(1))
    ids <- lapply(x, function(value) if (is.list(value)) value[["id"]])
    invalid <- logical(length(each))
  }
  each[invalid] <- NA_character_
  ids <- lapply(ids, .tt_id_back)
  # Held records go in the request: sent one at a time, the library would treat them as a
  # stream and send part-filled batches whenever the reader pauses. Only a record R cannot
  # write is sent, with every record, so it keeps its position.
  if (!anyNA(each)) {
    return(list(array = paste0("[", paste(each, collapse = ","), "]"), each = character(), ids = ids))
  }
  list(array = NULL, each = unname(each), ids = ids)
}

# One JSON object per data frame row: one line each, since JSON text holds no raw newline.
.tt_lines <- function(x) {
  path <- tempfile(fileext = ".jsonl")
  on.exit(unlink(path))
  # Unopened, the connection is opened for bytes, and stream_out writes UTF-8.
  jsonlite::stream_out(x, file(path), pagesize = max(1L, nrow(x)), verbose = FALSE, na = "null",
                       null = "null", digits = I(17), auto_unbox = TRUE,
                       json_verbatim = TRUE, force = FALSE)
  readLines(path, encoding = "UTF-8")
}
