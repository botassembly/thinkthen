source(file.path(dirname(sub("^--file=", "", grep("^--file=", commandArgs(), value = TRUE))), "support.R"))
# Feature: descriptions retain values, and an unknown name reaches the library through
# both the call and the constructor, which refuse it alike.
client <- tt_client(backend = "openai", url = Sys.getenv("THINKTHEN_TEST_URL"), api_key = "synthetic-local-key", retry = tt_retry(max_retries = 0))
for (verb in c("choose", "tag", "score", "rank")) {
  field <- switch(verb, choose = "choices", tag = "labels", "levels")
  called <- condition(do.call(get(paste0("tt_", verb)), list("alpha", "Which?", c("a", "b"), descriptions = c(a = "", other = "unknown"), client = client, details=TRUE)), "thinkthen_usage_error")
  constructor <- get(paste0("tt_", verb, "_question"))
  built <- condition(constructor("Which?", c("a", "b"), descriptions = c(other = "unknown")), "thinkthen_usage_error")
  stopifnot(identical(called$code, built$code), identical(conditionMessage(called), conditionMessage(built)),
            grepl("descriptions", conditionMessage(built), fixed = TRUE))
  valid <- constructor("Which?", c("a", "b"), descriptions = c(a = "", b = "Meaning"))
  saved <- jsonlite::fromJSON(tt_toolbox_to_json(tt_toolbox(list(entry = valid))), simplifyVector = FALSE)$entries$entry$question[[field]]
  stopifnot(identical(saved[[1]]$description, ""), identical(saved[[2]]$description, "Meaning"))
}
tt_close(client)
actual <- condition(tt_decide_question("Which?", descriptions = c(a = "Meaning")), "thinkthen_usage_error")
stopifnot(grepl("descriptions", conditionMessage(actual), fixed = TRUE))
cat("R descriptions preserve values and reach the library's diagnostic\n")
