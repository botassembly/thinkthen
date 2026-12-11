source(file.path(dirname(sub("^--file=", "", grep("^--file=", commandArgs(), value = TRUE))), "support.R"))
# Feature: records R already holds go in the request, so a reader that pauses on its rows
# never makes the library send part-filled batches: 200 records at batch 20 are 10 requests.
local({
  .GlobalEnv$.thinkthen_rows <- 0L
  # Pause after the first row of each batch, as a caller slow on its rows would.
  trace("fromJSON", where = asNamespace("jsonlite"), print = FALSE,
    tracer = quote(if (is.character(txt) && length(txt) == 1L && grepl("\"position\"", txt, fixed = TRUE)) {
      .GlobalEnv$.thinkthen_rows <- .GlobalEnv$.thinkthen_rows + 1L
      if (.GlobalEnv$.thinkthen_rows %% 20L == 1L) Sys.sleep(0.3)
    }))
  on.exit({
    untrace("fromJSON", where = asNamespace("jsonlite"))
    rm(".thinkthen_rows", envir = .GlobalEnv)
  })
  client <- tt_client(backend = "openai", url = Sys.getenv("THINKTHEN_TEST_URL"), model = "loopback",
                      api_key = "synthetic-local-key", batch = 20, retry = tt_retry(max_retries = 0))
  for (records in list(data.frame(body = sprintf("record %d", 1:200)),
                       as.list(sprintf("record %d", 1:200)))) {
    before <- tt_usage(client)$attempts
    rows <- tt_decide(details = TRUE, records, "Ready?", field = if (is.data.frame(records)) "/body", client = client)
    requests <- tt_usage(client)$attempts - before
    if (requests != 10) stop("200 records at batch 20 took ", requests, " requests")
    stopifnot(nrow(rows) == 200L)
  }
  tt_close(client)
})
stub <- tt_client(backend = "stub")
large <- data.frame(body = sprintf("record %d", seq_len(20000L)))
elapsed <- system.time(rows <- tt_decide(details = TRUE, large, "Ready?", field = "/body", client = stub))[["elapsed"]]
stopifnot(nrow(rows) == 20000L)
cat("Stub rows per second on 20,000 rows:", round(20000 / elapsed), "\n")
tt_close(stub)
cat("R held records send full batches passed\n")
