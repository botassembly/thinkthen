#' Save details as shared JSON rows, with character offsets from zero.
#'
#' @param details A details table returned by a ThinkThen function.
#' @param path A JSON Lines file to write.
#' @export
tt_details_write <- function(details, path) {
  .tt_result(details)
  lines <- vapply(details$source, function(source) {
    json <- attr(source, "json", exact = TRUE)
    if (is.null(json)) .tt_layer_error("usage.argument")
    # A row whose spans R counts otherwise carries its saved form, which counts characters
    # from zero. The library writes members in name order, so that form is the last `saved`
    # member, and the outer `source` follows it.
    if (grepl('"saved":', json, fixed = TRUE)) sub('^.*"saved":(.*),"source":.*$', "\\1", json) else json
  }, character(1))
  writeLines(lines, path, useBytes = TRUE)
  invisible(details)
}
