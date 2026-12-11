# Feature: large frames cross the serializer once, independently of row count.
local({
  .GlobalEnv$.thinkthen_frame_calls <- 0L
  trace("stream_out", where = asNamespace("jsonlite"), print = FALSE,
    tracer = quote(if (is.data.frame(x)) {
      .GlobalEnv$.thinkthen_frame_calls <- .GlobalEnv$.thinkthen_frame_calls + 1L
    }))
  on.exit({
    untrace("stream_out", where = asNamespace("jsonlite"))
    rm(".thinkthen_frame_calls", envir = .GlobalEnv)
  })
  source(file.path(dirname(sub("^--file=", "", grep("^--file=", commandArgs(), value = TRUE))), "support.R"))
  stub <- tt_client(backend = "stub")
  large <- data.frame(body = rep("βeta", 100000L))
  elapsed <- system.time(result <- tt_decide(details = TRUE, large, "Ready?", field = "/body", client = stub))[["elapsed"]]
  message("Frame serialization calls: ", .GlobalEnv$.thinkthen_frame_calls)
  cat("Stub rows per second:", round(nrow(large) / elapsed), "\n")
  stopifnot(.GlobalEnv$.thinkthen_frame_calls == 1L, nrow(result) == nrow(large),
    identical(result$position, as.double(seq_len(nrow(large)))),
    all(result$status == "answered"), identical(result$item,large))
})
cat("R single-call large frame encoding passed\n")
