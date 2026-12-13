/* Generated from Rust exports and contract registries. Do not edit. */
/*
 * ThinkThen C interface.
 *
 * Return values. A function that returns a status returns THINKTHEN_OK (0) on
 * success, or the negative of a thinkthen_code on failure, for example
 * -THINKTHEN_CODE_USAGE_QUESTION. Some also return THINKTHEN_UNSURE when the model is
 * not sure, or THINKTHEN_END, THINKTHEN_NEEDS_INPUT and THINKTHEN_PENDING while reading a
 * call; each function lists the values it returns. Write rc != THINKTHEN_OK, not rc == -1.
 *
 * Errors. Every status-returning function takes a last thinkthen_error *error, which may be
 * NULL. When it is not NULL, initialize it with THINKTHEN_ERROR_INIT: a failure
 * fills error->code and error->message, and success leaves it empty. Free it with
 * thinkthen_error_free. Passing it again frees what it held, so reusing one error
 * variable never leaks. An error whose struct_size is not set returns
 * -THINKTHEN_CODE_USAGE_ABI and is left untouched.
 *
 * The general call. Ten functions reach every operation: thinkthen_abi_version,
 * thinkthen_general_client_open, thinkthen_client_free, thinkthen_general_open,
 * thinkthen_general_send, thinkthen_general_end_input, thinkthen_general_next,
 * thinkthen_general_cancel, thinkthen_general_free and thinkthen_buffer_free.
 * Requests, records and results are JSON. These functions report a failure in a
 * thinkthen_buffer *error instead: it holds one JSON object with the error's code,
 * family, class and message. {"operation": "describe"} lists every operation.
 * thinkthen_general_error gives the standard error a language layer raises itself.
 * thinkthen_general_next_within reads with a time limit, for a language that must look
 * for an interrupt between short waits.
 * thinkthen_general_row_string gives a result row's text form from its JSON.
 * thinkthen_general_settled counts the input records a caller no longer needs to hold.
 *
 * Supported C interface. The functions taught in the published C guide at
 * https://thinkthen.dev/sdks/c/ are the supported C interface. Other exports serve the
 * language packages and may change in any 0.x release.
 *
 * Text. Text is UTF-8, passed as a pointer and a byte length. Pass
 * THINKTHEN_NUL_TERMINATED as the length for a NUL-terminated string. The library
 * copies input before returning. A question or settings
 * argument that is not UTF-8 is refused with -THINKTHEN_CODE_USAGE_ABI. Record text that is
 * not UTF-8 fails with -THINKTHEN_CODE_RECORD_INVALID in a scalar call, or record.invalid
 * in its own row in a collection call. Text it returns (thinkthen_text) is not
 * NUL-terminated; print it with printf("%.*s", (int)text.len, text.data).
 *
 * Ownership. Each object has one free function: thinkthen_settings_free,
 * thinkthen_client_free, thinkthen_question_free, thinkthen_toolbox_free,
 * thinkthen_call_free, thinkthen_general_free,
 * thinkthen_row_free, thinkthen_error_free and thinkthen_buffer_free. Each accepts NULL. Initialize a row
 * with THINKTHEN_ROW_INIT; passing it again frees what it held. A thinkthen_buffer
 * output is overwritten, not freed, so free it before passing it again. A handle
 * output such as thinkthen_call ** is overwritten too. A view such as
 * thinkthen_text, thinkthen_span or thinkthen_record_view borrows from the row it
 * came from and lasts until that is freed.
 *
 * Threads. A settings, question or toolbox object is used by one thread at a time
 * while it changes; once built, a question may be read by many threads. A client
 * may be shared by every thread. One thread drives a call at a time, and
 * thinkthen_call_cancel and thinkthen_general_cancel may run on any thread. Each
 * function's Pointers and threads note says what it needs.
 */
#ifndef THINKTHEN_API
#if defined(_WIN32) && defined(THINKTHEN_BUILD)
#define THINKTHEN_API __declspec(dllexport)
#elif defined(_WIN32)
#define THINKTHEN_API __declspec(dllimport)
#elif defined(__GNUC__)
#define THINKTHEN_API __attribute__((visibility("default")))
#else
#define THINKTHEN_API
#endif
#endif
#ifndef THINKTHEN_REGISTRY_H
#define THINKTHEN_REGISTRY_H
/** Marks a function whose returned status must be checked. */
#ifndef THINKTHEN_NODISCARD
#if defined(__GNUC__) || defined(__clang__)
#define THINKTHEN_NODISCARD __attribute__((warn_unused_result))
#elif defined(__cplusplus) && __cplusplus >= 201703L
#define THINKTHEN_NODISCARD [[nodiscard]]
#elif defined(_MSC_VER)
#include <sal.h>
#define THINKTHEN_NODISCARD _Check_return_
#else
#define THINKTHEN_NODISCARD
#endif
#endif
/** The library version this header describes; thinkthen_version() gives the loaded library's. */
#define THINKTHEN_VERSION "0.3.0"
/** The major part of THINKTHEN_VERSION. */
#define THINKTHEN_VERSION_MAJOR 0u
/** The minor part of THINKTHEN_VERSION. */
#define THINKTHEN_VERSION_MINOR 3u
/** The patch part of THINKTHEN_VERSION. */
#define THINKTHEN_VERSION_PATCH 0u
/** The binary interface this header needs: THINKTHEN_ABI_MAJOR in the high 16 bits, THINKTHEN_ABI_MINOR in the low 16. Pass it to thinkthen_abi_compatible with thinkthen_abi_version(). */
#define THINKTHEN_ABI_VERSION 393217u
/** The binary interface's major version; a library with another major is incompatible. */
#define THINKTHEN_ABI_MAJOR 6u
/** The binary interface's minor version; a library with this minor or a later one is compatible. */
#define THINKTHEN_ABI_MINOR 1u
/** The code name a binding reports when the loaded library's binary interface is incompatible. */
#define THINKTHEN_ABI_ERROR_CODE "usage.abi"
/** The message a binding reports when the loaded library's binary interface is incompatible. */
#define THINKTHEN_ABI_ERROR_MESSAGE "the native ABI is incompatible"
/** The environment variable that names the one native library a loading binding opens. */
#define THINKTHEN_LIBRARY_VARIABLE "THINKTHEN_LIBRARY"
/** The message a loading binding reports when that variable is not an absolute path. */
#define THINKTHEN_LIBRARY_PATH_MESSAGE "THINKTHEN_LIBRARY must be an absolute path"
/** Pass as a text length to read a NUL-terminated string instead of a counted one. */
#define THINKTHEN_NUL_TERMINATED SIZE_MAX
/**
 * Every error code, shared by every ThinkThen library. A failing function returns
 * the negative of one, such as -THINKTHEN_CODE_RECORD_EMPTY. thinkthen_code_name gives
 * its dotted name, such as "record.empty", and thinkthen_code_family its family.
 */
typedef enum thinkthen_code {
  /** usage.threshold: A cut or band is out of range or not allowed for this function. */
  THINKTHEN_CODE_USAGE_THRESHOLD = 1001,
  /** usage.question: The question is not valid: blank or missing a part it needs. */
  THINKTHEN_CODE_USAGE_QUESTION = 1002,
  /** usage.name: A name is blank, repeated, or not the name of an existing question. */
  THINKTHEN_CODE_USAGE_NAME = 1003,
  /** usage.settings: The settings are not valid. */
  THINKTHEN_CODE_USAGE_SETTINGS = 1004,
  /** usage.backend: The backend is unknown, or not allowed here. */
  THINKTHEN_CODE_USAGE_BACKEND = 1005,
  /** usage.url: The URL is not valid. */
  THINKTHEN_CODE_USAGE_URL = 1006,
  /** usage.key-missing: The backend needs an API key and none was given or found. */
  THINKTHEN_CODE_USAGE_KEY_MISSING = 1007,
  /** usage.batch: The batch size is not a positive count. */
  THINKTHEN_CODE_USAGE_BATCH = 1008,
  /** usage.pointer: A pointer, such as a field pointer, is not a valid JSON Pointer. */
  THINKTHEN_CODE_USAGE_POINTER = 1009,
  /** usage.sql-policy: The database administrator's SQL policy is not valid. */
  THINKTHEN_CODE_USAGE_SQL_POLICY = 1010,
  /** usage.sql-selection: The database administrator does not allow this backend and model. */
  THINKTHEN_CODE_USAGE_SQL_SELECTION = 1011,
  /** usage.abi: A struct, handle or slot is not one this library made or initialized, or the library's binary interface is incompatible. */
  THINKTHEN_CODE_USAGE_ABI = 1012,
  /** usage.closed: The client or call was used after it was closed. */
  THINKTHEN_CODE_USAGE_CLOSED = 1013,
  /** usage.function: This function does not fit the question's or row's function. */
  THINKTHEN_CODE_USAGE_FUNCTION = 1014,
  /** usage.record-kind: The record kind is unknown. */
  THINKTHEN_CODE_USAGE_RECORD_KIND = 1015,
  /** usage.offsets: The offset unit is unknown. */
  THINKTHEN_CODE_USAGE_OFFSETS = 1016,
  /** usage.argument: An argument is NULL, out of range, or not allowed here. */
  THINKTHEN_CODE_USAGE_ARGUMENT = 1017,
  /** usage.option: An option is not valid for this function. */
  THINKTHEN_CODE_USAGE_OPTION = 1018,
  /** usage.column: A table column, answer column or field pointer is not valid. */
  THINKTHEN_CODE_USAGE_COLUMN = 1019,
  /** usage.sheet: The table sheet selection is not valid. */
  THINKTHEN_CODE_USAGE_SHEET = 1020,
  /** usage.output: The table answers cannot go to the output asked for. */
  THINKTHEN_CODE_USAGE_OUTPUT = 1021,
  /** usage.table: The table input file cannot be used as it is. */
  THINKTHEN_CODE_USAGE_TABLE = 1022,
  /** usage.experiment: The experiment file, or a file it names, is not valid. */
  THINKTHEN_CODE_USAGE_EXPERIMENT = 1023,
  /** usage.held-out-spent: The experiment's held-out part was already scored; scoring again needs new reviewed records. */
  THINKTHEN_CODE_USAGE_HELD_OUT_SPENT = 1024,
  /** usage.saved-answers: An offline experiment lacks the saved answers or measured costs it needs; run it online. */
  THINKTHEN_CODE_USAGE_SAVED_ANSWERS = 1025,
  /** usage.shell: The experiment's eval program was not allowed to run. */
  THINKTHEN_CODE_USAGE_SHELL = 1026,
  /** usage.price: A routing candidate has no configured price. */
  THINKTHEN_CODE_USAGE_PRICE = 1027,
  /** usage.not-allowed: The client does not allow this operation, a program, or a backend other than its own. */
  THINKTHEN_CODE_USAGE_NOT_ALLOWED = 1028,
  /** record.json: The record is not valid JSON. A record error: that record's row fails and the call goes on. */
  THINKTHEN_CODE_RECORD_JSON = 2001,
  /** record.missing: The record is a missing value. A record error: that record's row fails and the call goes on. */
  THINKTHEN_CODE_RECORD_MISSING = 2002,
  /** record.too-large: The record is larger than the backend accepts. A record error: that record's row fails and the call goes on. */
  THINKTHEN_CODE_RECORD_TOO_LARGE = 2003,
  /** record.invalid: The record could not be read, for example text that is not UTF-8. A record error: that record's row fails and the call goes on. */
  THINKTHEN_CODE_RECORD_INVALID = 2004,
  /** record.empty: The record's text is blank, so it is never sent. A record error: that record's row fails and the call goes on. */
  THINKTHEN_CODE_RECORD_EMPTY = 2005,
  /** backend.transport: The backend could not be reached. A record error: that record's row fails and the call goes on. */
  THINKTHEN_CODE_BACKEND_TRANSPORT = 3001,
  /** backend.status: The backend refused the request. A record error: that record's row fails and the call goes on. */
  THINKTHEN_CODE_BACKEND_STATUS = 3002,
  /** backend.reply: The backend's reply could not be read. A record error: that record's row fails and the call goes on. */
  THINKTHEN_CODE_BACKEND_REPLY = 3003,
  /** local.cancelled: The call was cancelled. */
  THINKTHEN_CODE_LOCAL_CANCELLED = 4001,
  /** local.io: A local file could not be read or written. */
  THINKTHEN_CODE_LOCAL_IO = 4002,
  /** local.toolbox: A toolbox could not be read. */
  THINKTHEN_CODE_LOCAL_TOOLBOX = 4003,
  /** local.accounting: Client accounting exceeded its supported range before another request could be sent. */
  THINKTHEN_CODE_LOCAL_ACCOUNTING = 4004,
  /** local.request-limit: The client request allowance is exhausted; no further request was sent. */
  THINKTHEN_CODE_LOCAL_REQUEST_LIMIT = 4005,
  /** local.eval: The experiment's eval program failed, ran past its time limit or printed something other than one JSON value. */
  THINKTHEN_CODE_LOCAL_EVAL = 4006,
  /** internal.bug: A bug in this library; please report it. */
  THINKTHEN_CODE_INTERNAL_BUG = 5001,
} thinkthen_code;
/** The ten functions a question can ask. */
typedef enum thinkthen_function {
  /** decide: Answer yes or no. */
  THINKTHEN_FUNCTION_DECIDE = 1,
  /** choose: Pick one of the choices. */
  THINKTHEN_FUNCTION_CHOOSE = 2,
  /** tag: Pick every label that applies. */
  THINKTHEN_FUNCTION_TAG = 3,
  /** score: Place the text on ordered levels and give a number. */
  THINKTHEN_FUNCTION_SCORE = 4,
  /** find: Find the part of the text that answers the question. */
  THINKTHEN_FUNCTION_FIND = 7,
  /** recognize: Find names of the given kinds. */
  THINKTHEN_FUNCTION_RECOGNIZE = 8,
  /** relate: Find relations between recognized names. */
  THINKTHEN_FUNCTION_RELATE = 9,
  /** filter: Keep the records the answer is yes for. */
  THINKTHEN_FUNCTION_FILTER = 5,
  /** rank: Order the records by score. */
  THINKTHEN_FUNCTION_RANK = 6,
  /** annotate: Ask several named questions at once. */
  THINKTHEN_FUNCTION_ANNOTATE = 10,
} thinkthen_function;
/** The backends a client can use. The stub answers without a network or a key. */
typedef enum thinkthen_backend {
  /** systemone: The System One service; needs an API key. */
  THINKTHEN_BACKEND_SYSTEMONE = 1,
  /** openai: An OpenAI-compatible service; needs an API key. */
  THINKTHEN_BACKEND_OPENAI = 2,
  /** stub: A local stand-in that answers without a network or a key, for tests. */
  THINKTHEN_BACKEND_STUB = 3,
} thinkthen_backend;
/** A row's status. Read its answer only when it is THINKTHEN_STATUS_ANSWERED. */
typedef enum thinkthen_status {
  /** answered: The row has an answer. */
  THINKTHEN_STATUS_ANSWERED = 1,
  /** unsure: The model was not sure, so the row has no answer. */
  THINKTHEN_STATUS_UNSURE = 2,
  /** failed: The record failed; the row's error says why. */
  THINKTHEN_STATUS_FAILED = 3,
} thinkthen_status;
/** How a record's bytes are read: as text, as JSON, or as a missing or unreadable value. */
typedef enum thinkthen_record_kind {
  /** text: The bytes are UTF-8 text. */
  THINKTHEN_RECORD_TEXT = 0,
  /** json: The bytes are one JSON value. */
  THINKTHEN_RECORD_JSON = 1,
  /** missing: A missing value, such as SQL NULL; it fails as record.missing. */
  THINKTHEN_RECORD_MISSING = 2,
  /** invalid: A value the caller could not convert; it fails as record.invalid. */
  THINKTHEN_RECORD_INVALID = 3,
} thinkthen_record_kind;
/** The unit of span offsets. C uses THINKTHEN_OFFSET_UTF8, which counts bytes. */
typedef enum thinkthen_offset {
  /** utf8: Byte offsets into UTF-8 text. */
  THINKTHEN_OFFSET_UTF8 = 0,
  /** utf16: UTF-16 code unit offsets. */
  THINKTHEN_OFFSET_UTF16 = 1,
  /** code_points: Code point offsets, end exclusive. */
  THINKTHEN_OFFSET_CODE_POINTS = 2,
  /** code_points_inclusive: Code point offsets, end inclusive. */
  THINKTHEN_OFFSET_CODE_POINTS_INCLUSIVE = 3,
} thinkthen_offset;
/** The thinkthen_id kind for absent. */
#define THINKTHEN_ID_ABSENT 0u
/** The thinkthen_id kind for string. */
#define THINKTHEN_ID_STRING 1u
/** The thinkthen_id kind for signed. */
#define THINKTHEN_ID_SIGNED 2u
/** The thinkthen_id kind for unsigned. */
#define THINKTHEN_ID_UNSIGNED 3u
#endif /* THINKTHEN_REGISTRY_H */


#ifndef THINKTHEN_H
#define THINKTHEN_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include <stdlib.h>

/**
 * Success: the function did what it says, or wrote the next row.
 */
#define THINKTHEN_OK 0

/**
 * A call has no more rows; failed records do not change this.
 */
#define THINKTHEN_END 1

/**
 * A streaming call waits for the next record or thinkthen_call_end_input.
 */
#define THINKTHEN_NEEDS_INPUT 2

/**
 * Not sure; no answer was written. This is not an engine error code.
 */
#define THINKTHEN_UNSURE 4

/**
 * Kept for compatibility. Failures return the negative of a thinkthen_code, never this value.
 */
#define THINKTHEN_ERROR -1

/**
 * A timed wait ended with nothing to give; the call is unchanged, so wait again.
 */
#define THINKTHEN_PENDING 3

/**
 * An open call. One thread drives it at a time; thinkthen_call_cancel may run on any thread.
 * Free it with thinkthen_call_free.
 */
typedef struct thinkthen_call thinkthen_call;

/**
 * A cancellation token shared with the settings and clients that copy it.
 */
typedef struct thinkthen_cancel thinkthen_cancel;

/**
 * An open client. Any thread may use it, and calls opened from it outlive it. Free it with
 * thinkthen_client_free.
 */
typedef struct thinkthen_client thinkthen_client;

/**
 * An open general call. One thread drives it at a time; thinkthen_general_cancel may run on
 * any thread. Free it with thinkthen_general_free.
 */
typedef struct thinkthen_general thinkthen_general;

/**
 * A question. One thread at a time changes it; once complete, many threads may use it.
 * Free it with thinkthen_question_free.
 */
typedef struct thinkthen_question thinkthen_question;

/**
 * Private row allocation. Its fields and ownership are not part of the C interface.
 */
typedef struct thinkthen_row_data thinkthen_row_data;

/**
 * Settings for a client, copied when it opens. Free them with thinkthen_settings_free.
 */
typedef struct thinkthen_settings thinkthen_settings;

/**
 * A set of named questions, each copied in. Free it with thinkthen_toolbox_free.
 */
typedef struct thinkthen_toolbox thinkthen_toolbox;

/**
 * Bytes the library allocated for the caller. Free them with thinkthen_buffer_free, or with
 * the free function of the error or row that holds the buffer.
 */
typedef struct thinkthen_buffer {
  /**
   * UTF-8 bytes, not NUL-terminated; NULL when empty.
   */
  uint8_t *data;
  /**
   * The byte length.
   */
  size_t len;
} thinkthen_buffer;

/**
 * Why a function failed. Initialize it with THINKTHEN_ERROR_INIT and free it with
 * thinkthen_error_free; passing it again frees what it held.
 */
typedef struct thinkthen_error {
  /**
   * The caller's allocation size, preserved by cleanup.
   */
  uint32_t struct_size;
  /**
   * The thinkthen_code, or 0 when there is no error.
   */
  int32_t code;
  /**
   * The backend's HTTP status, or 0 when there is none.
   */
  uint16_t http_status;
  /**
   * The message, owned by the error; it never holds a key.
   */
  struct thinkthen_buffer message;
} thinkthen_error;

/**
 * UTF-8 text as a pointer and a byte length, not NUL-terminated. Text passed in is copied;
 * text written out borrows from the value it came from.
 */
typedef struct thinkthen_text {
  /**
   * The bytes; NULL only when len is 0.
   */
  const char *data;
  /**
   * The byte length, or THINKTHEN_NUL_TERMINATED for text passed in.
   */
  size_t len;
} thinkthen_text;

/**
 * One relation rule for thinkthen_question_add_rule; copied before return.
 */
typedef struct thinkthen_rule {
  /**
   * The kind of name the relation starts from.
   */
  struct thinkthen_text source;
  /**
   * The kind of name it points to.
   */
  struct thinkthen_text target;
  /**
   * The relation's name, such as "works_for".
   */
  struct thinkthen_text relation;
  /**
   * How the model should read the relation; data NULL to leave it out.
   */
  struct thinkthen_text reads;
  /**
   * 1 when the relation runs both ways, 0 when it runs from source to target.
   */
  uint8_t either;
} thinkthen_rule;

/**
 * One record's result. Initialize it with THINKTHEN_ROW_INIT and free it with
 * thinkthen_row_free; passing it again frees what it held. Read answers with thinkthen_row_answer_*.
 */
typedef struct thinkthen_row {
  /**
   * The caller's allocation size, preserved by cleanup.
   */
  uint32_t struct_size;
  /**
   * The question's function.
   */
  thinkthen_function function;
  /**
   * Whether the record was answered, not sure, or failed.
   */
  thinkthen_status status;
  /**
   * The record's input position, 1 for the first.
   */
  uint64_t position;
  /**
   * The answer's probability, or NaN when its function has none.
   */
  double probability;
  /**
   * A failed record's thinkthen_code, or 0.
   */
  int32_t error_code;
  /**
   * Private owned result storage. Never read, change or free this pointer directly.
   */
  struct thinkthen_row_data *private_data;
} thinkthen_row;

/**
 * A label and its probability, as the detail readers write it; label borrows from the row.
 */
typedef struct thinkthen_probability {
  /**
   * The label.
   */
  struct thinkthen_text label;
  /**
   * Its probability, from 0 to 1.
   */
  double probability;
} thinkthen_probability;

/**
 * A part of a text, as thinkthen_row_answer_span and the piece and kind details write it.
 * Its text borrows from the row.
 */
typedef struct thinkthen_span {
  /**
   * 1 when a part answers the question; 0 when the answer is that none does.
   */
  uint8_t present;
  /**
   * The part's text; not NUL-terminated.
   */
  struct thinkthen_text text;
  /**
   * Where the part starts, in the call's offset unit (bytes for C).
   */
  uint64_t start;
  /**
   * Where the part ends, exclusive, in the same unit.
   */
  uint64_t end;
} thinkthen_span;

/**
 * One input piece and its boundary-tag probabilities, borrowed from a row.
 */
typedef struct thinkthen_piece_detail {
  /**
   * The original piece and its offsets in the call's host units.
   */
  struct thinkthen_span span;
  /**
   * Every boundary-tag probability, including unselected tags.
   */
  const struct thinkthen_probability *tags;
  /**
   * The number of tags.
   */
  size_t tag_count;
} thinkthen_piece_detail;

/**
 * One proposed name and its complete kind probabilities, borrowed from a row.
 */
typedef struct thinkthen_kind_detail {
  /**
   * The proposed name and its offsets in the call's host units.
   */
  struct thinkthen_span span;
  /**
   * Every kind probability, including unselected kinds.
   */
  const struct thinkthen_probability *kinds;
  /**
   * The number of kinds.
   */
  size_t kind_count;
} thinkthen_kind_detail;

/**
 * Complete recognition detail. Missing detail has both counts zero in every state.
 */
typedef struct thinkthen_recognition_detail {
  /**
   * The original pieces and their boundary-tag distributions.
   */
  const struct thinkthen_piece_detail *pieces;
  /**
   * The number of pieces.
   */
  size_t piece_count;
  /**
   * The proposed names and their kind distributions.
   */
  const struct thinkthen_kind_detail *names;
  /**
   * The number of proposed names.
   */
  size_t name_count;
} thinkthen_recognition_detail;

/**
 * One name a relation joins; its texts borrow from the row.
 */
typedef struct thinkthen_endpoint {
  /**
   * The kind of name.
   */
  struct thinkthen_text kind;
  /**
   * The name as it appears in the record.
   */
  struct thinkthen_text text;
  /**
   * Where the name starts, in the call's offset unit.
   */
  uint64_t start;
  /**
   * Where the name ends, exclusive.
   */
  uint64_t end;
} thinkthen_endpoint;

/**
 * A relation between two names, as thinkthen_row_answer_relations and thinkthen_row_detail_pairs
 * write it; its texts borrow from the row.
 */
typedef struct thinkthen_relation {
  /**
   * The name the relation starts from.
   */
  struct thinkthen_endpoint source;
  /**
   * The name the relation points to.
   */
  struct thinkthen_endpoint target;
  /**
   * The relation's name, from the question's rule.
   */
  struct thinkthen_text relation;
  /**
   * How likely the relation holds, from 0 to 1.
   */
  double probability;
  /**
   * 1 when the rule runs both ways, 0 otherwise.
   */
  uint8_t either;
} thinkthen_relation;

/**
 * A record's id, exactly as given: integers never pass through a double.
 */
typedef struct thinkthen_id {
  /**
   * Which field holds the id: THINKTHEN_ID_ABSENT, _STRING, _SIGNED or _UNSIGNED.
   */
  uint32_t kind;
  /**
   * The id, for THINKTHEN_ID_STRING; borrows from the row.
   */
  struct thinkthen_text text;
  /**
   * The id, for THINKTHEN_ID_SIGNED.
   */
  int64_t signed_value;
  /**
   * The id, for THINKTHEN_ID_UNSIGNED.
   */
  uint64_t unsigned_value;
} thinkthen_id;

/**
 * Which question, backend and model gave a row, failed rows included; texts borrow from the row.
 */
typedef struct thinkthen_source {
  /**
   * A stable identity of the question.
   */
  struct thinkthen_text question_identity;
  /**
   * The backend, a thinkthen_backend value.
   */
  thinkthen_backend backend;
  /**
   * The model the backend used.
   */
  struct thinkthen_text model;
} thinkthen_source;

/**
 * A recognized name, as thinkthen_row_answer_names writes it; its texts borrow from the row.
 */
typedef struct thinkthen_name {
  /**
   * The kind of name, one of the question's kinds.
   */
  struct thinkthen_text kind;
  /**
   * The name as it appears in the record.
   */
  struct thinkthen_text text;
  /**
   * Where the name starts, in the call's offset unit.
   */
  uint64_t start;
  /**
   * Where the name ends, exclusive.
   */
  uint64_t end;
  /**
   * How likely the name is right, from 0 to 1.
   */
  double probability;
} thinkthen_name;

/**
 * One record for thinkthen_call_open_records_*; its bytes are copied before the call opens.
 */
typedef struct thinkthen_record_input {
  /**
   * sizeof(thinkthen_record_input), at most record_stride.
   */
  uint32_t struct_size;
  /**
   * How to read data, a thinkthen_record_kind; missing and invalid records need no data.
   */
  thinkthen_record_kind kind;
  /**
   * The record's bytes for text or JSON; NULL only when len is 0.
   */
  const char *data;
  /**
   * The byte length, or THINKTHEN_NUL_TERMINATED.
   */
  size_t len;
} thinkthen_record_input;

/**
 * A many-record result's input, as thinkthen_row_original writes it, with its kind and bytes as
 * sent, failed records included. Missing and invalid records have no bytes. The bytes may
 * not be UTF-8, so this is not a thinkthen_text.
 */
typedef struct thinkthen_record_view {
  /**
   * How the record was sent, a thinkthen_record_kind.
   */
  thinkthen_record_kind kind;
  /**
   * The record's bytes, borrowed from the row or value.
   */
  const char *data;
  /**
   * The byte length; not NUL-terminated.
   */
  size_t len;
} thinkthen_record_view;

/**
 * Observed tokens; an unknown reported total denotes arithmetic overflow.
 */
typedef struct thinkthen_token_usage {
  /**
   * Known token subtotal, meaningful only when reported_known is true.
   */
  uint64_t reported;
  /**
   * Finished attempts lacking a reported count for this dimension.
   */
  uint64_t unknown_attempts;
  /**
   * Whether the subtotal fits in reported; missing attempts are counted separately.
   */
  bool reported_known;
} thinkthen_token_usage;

/**
 * Independently copied cumulative usage. Initialize struct_size before a getter.
 */
typedef struct thinkthen_usage {
  /**
   * Set to sizeof(thinkthen_usage).
   */
  uint32_t struct_size;
  /**
   * Actual send attempts.
   */
  uint64_t attempts;
  /**
   * Fully received bounded response bodies.
   */
  uint64_t responses;
  /**
   * Attempts retrying an HTTP status.
   */
  uint64_t status_retries;
  /**
   * Attempts retrying a connection.
   */
  uint64_t connection_retries;
  /**
   * Encoded request bytes including retries.
   */
  uint64_t request_body_bytes;
  /**
   * Engine calls that have not settled, including paused input.
   */
  uint64_t active_calls;
  /**
   * Transport attempts that have not finished.
   */
  uint64_t active_attempts;
  /**
   * Observed input tokens.
   */
  struct thinkthen_token_usage input_tokens;
  /**
   * Observed output tokens.
   */
  struct thinkthen_token_usage output_tokens;
} thinkthen_usage;

#ifdef __cplusplus
extern "C" {
#endif // __cplusplus

/**
 * Copy the complete ordered word array into a question.
 * Pointers and threads:
 * question is exclusive; data holds count readable NUL-terminated strings;
 * error is NULL or initialized. Inputs are copied before return.
 */
THINKTHEN_API THINKTHEN_NODISCARD
int32_t thinkthen_question_set_choices(struct thinkthen_question *question,
                                       const char *const *data,
                                       size_t count,
                                       struct thinkthen_error *error);

/**
 * Copy the complete ordered word array into a question.
 * Pointers and threads:
 * question is exclusive; data holds count readable NUL-terminated strings;
 * error is NULL or initialized. Inputs are copied before return.
 */
THINKTHEN_API THINKTHEN_NODISCARD
int32_t thinkthen_question_set_labels(struct thinkthen_question *question,
                                      const char *const *data,
                                      size_t count,
                                      struct thinkthen_error *error);

/**
 * Copy the complete ordered word array into a question.
 * Pointers and threads:
 * question is exclusive; data holds count readable NUL-terminated strings;
 * error is NULL or initialized. Inputs are copied before return.
 */
THINKTHEN_API THINKTHEN_NODISCARD
int32_t thinkthen_question_set_levels(struct thinkthen_question *question,
                                      const char *const *data,
                                      size_t count,
                                      struct thinkthen_error *error);

/**
 * Check a saved question's complete word order against a caller's enum.
 * Pointers and threads:
 * question is live; data holds count readable NUL-terminated words; error is NULL or initialized.
 */
THINKTHEN_API THINKTHEN_NODISCARD
int32_t thinkthen_question_expect_choices(const struct thinkthen_question *question,
                                          const char *const *data,
                                          size_t count,
                                          struct thinkthen_error *error);

/**
 * Say what a yes answer means, for a decide or filter question.
 *
 * The meaning is sent with the question so the model reads it, and setting it again replaces
 * it. Returns THINKTHEN_OK, or a negative code with the question unchanged:
 * -THINKTHEN_CODE_USAGE_QUESTION when the question is not decide or filter, or
 * -THINKTHEN_CODE_USAGE_ABI when the text is not UTF-8.
 * Pointers and threads:
 * One thread at a time may call this on a question; other questions may be used on other
 * threads. question is a live question. data points to len readable bytes, or to a NUL-
 * terminated string when len is THINKTHEN_NUL_TERMINATED; it is copied before return. error is
 * NULL or initialized with THINKTHEN_ERROR_INIT. On a negative return it holds the code and
 * message; passing it again frees what it held, so a reused error leaks nothing. Free it with
 * thinkthen_error_free after its last use.
 */
THINKTHEN_API THINKTHEN_NODISCARD
int32_t thinkthen_question_set_yes_means(struct thinkthen_question *question,
                                         const char *data,
                                         size_t len,
                                         struct thinkthen_error *error);

/**
 * Say what a no answer means, for a decide or filter question.
 *
 * Setting it again replaces it. Returns THINKTHEN_OK, or a negative code with the question
 * unchanged: -THINKTHEN_CODE_USAGE_QUESTION when the question is not decide or filter, or
 * -THINKTHEN_CODE_USAGE_ABI when the text is not UTF-8.
 * Pointers and threads:
 * One thread at a time may call this on a question; other questions may be used on other
 * threads. question is a live question. data points to len readable bytes, or to a NUL-
 * terminated string when len is THINKTHEN_NUL_TERMINATED; it is copied before return. error is
 * NULL or initialized with THINKTHEN_ERROR_INIT. On a negative return it holds the code and
 * message; passing it again frees what it held, so a reused error leaks nothing. Free it with
 * thinkthen_error_free after its last use.
 */
THINKTHEN_API THINKTHEN_NODISCARD
int32_t thinkthen_question_set_no_means(struct thinkthen_question *question,
                                        const char *data,
                                        size_t len,
                                        struct thinkthen_error *error);

/**
 * Describe one choice, label or level by name, for choose, tag, score and rank.
 *
 * Add the option first; describing the same name again replaces its description. Returns
 * THINKTHEN_OK, or a negative code with the question unchanged: -THINKTHEN_CODE_USAGE_QUESTION
 * when name is not one of the question's options or the function takes no descriptions, or
 * -THINKTHEN_CODE_USAGE_ABI when the text is not UTF-8. A question still missing its options
 * is checked when it runs instead.
 * Pointers and threads:
 * One thread at a time may call this on a question; other questions may be used on other
 * threads. question is a live question. name points to name_len readable bytes, or to a NUL-
 * terminated string when name_len is THINKTHEN_NUL_TERMINATED; it is copied before return.
 * description points to len readable bytes, or to a NUL-terminated string when len is
 * THINKTHEN_NUL_TERMINATED; it is copied before return. error is NULL or initialized with
 * THINKTHEN_ERROR_INIT. On a negative return it holds the code and message; passing it again
 * frees what it held, so a reused error leaks nothing. Free it with thinkthen_error_free after
 * its last use.
 */
THINKTHEN_API THINKTHEN_NODISCARD
int32_t thinkthen_question_set_description(struct thinkthen_question *question,
                                           const char *name,
                                           size_t name_len,
                                           const char *description,
                                           size_t len,
                                           struct thinkthen_error *error);

/**
 * Start a question that asks function about text.
 *
 * function is a thinkthen_function. recognize, relate and annotate take empty text; every
 * other function needs a question text. Returns THINKTHEN_OK with *out set to a new question,
 * or a negative code with *out set to NULL: -THINKTHEN_CODE_USAGE_FUNCTION for an unknown
 * function, -THINKTHEN_CODE_USAGE_QUESTION for blank text, or text given to a function that
 * takes none, or -THINKTHEN_CODE_USAGE_ABI when the text is not UTF-8. The caller owns *out
 * and frees it with thinkthen_question_free; an old handle in *out is not freed.
 * Pointers and threads:
 * Any thread may call this. data points to len readable bytes, or to a NUL-terminated string
 * when len is THINKTHEN_NUL_TERMINATED; it is copied before return. out is writable. error is
 * NULL or initialized with THINKTHEN_ERROR_INIT. On a negative return it holds the code and
 * message; passing it again frees what it held, so a reused error leaks nothing. Free it with
 * thinkthen_error_free after its last use.
 */
THINKTHEN_API THINKTHEN_NODISCARD
int32_t thinkthen_question_new(thinkthen_function function,
                               const char *data,
                               size_t len,
                               struct thinkthen_question **out,
                               struct thinkthen_error *error);

/**
 * Add one kind of name to recognize to a recognize question.
 *
 * Returns THINKTHEN_OK, or a negative code with the question unchanged:
 * -THINKTHEN_CODE_USAGE_QUESTION when the question is not recognize, or the kind is blank or
 * repeated, or -THINKTHEN_CODE_USAGE_ABI when the text is not UTF-8.
 * Pointers and threads:
 * One thread at a time may call this on a question; other questions may be used on other
 * threads. question is a live question. data points to len readable bytes, or to a NUL-
 * terminated string when len is THINKTHEN_NUL_TERMINATED; it is copied before return. error is
 * NULL or initialized with THINKTHEN_ERROR_INIT. On a negative return it holds the code and
 * message; passing it again frees what it held, so a reused error leaks nothing. Free it with
 * thinkthen_error_free after its last use.
 */
THINKTHEN_API THINKTHEN_NODISCARD
int32_t thinkthen_question_add_kind(struct thinkthen_question *question,
                                    const char *data,
                                    size_t len,
                                    struct thinkthen_error *error);

/**
 * Add one relation rule to a relate question.
 *
 * rule->relation names the relation, rule->source and rule->target the kinds it joins,
 * rule->reads (data NULL to leave it out) how to read it, and rule->either 1 when it runs both
 * ways. Returns THINKTHEN_OK, or a negative code with the question unchanged:
 * -THINKTHEN_CODE_USAGE_QUESTION when the question is not relate or the rule is blank or
 * repeated, -THINKTHEN_CODE_USAGE_ARGUMENT when either is not 0 or 1, or
 * -THINKTHEN_CODE_USAGE_ABI when the text is not UTF-8.
 * Pointers and threads:
 * One thread at a time may call this on a question; other questions may be used on other
 * threads. question is a live question. rule points to a readable rule whose text fields are
 * readable; they are copied. error is NULL or initialized with THINKTHEN_ERROR_INIT. On a
 * negative return it holds the code and message; passing it again frees what it held, so a
 * reused error leaks nothing. Free it with thinkthen_error_free after its last use.
 */
THINKTHEN_API THINKTHEN_NODISCARD
int32_t thinkthen_question_add_rule(struct thinkthen_question *question,
                                    const struct thinkthen_rule *rule,
                                    struct thinkthen_error *error);

/**
 * Set the cut a probability must reach for a yes or a choice.
 *
 * Returns THINKTHEN_OK, or a negative code with the question unchanged:
 * -THINKTHEN_CODE_USAGE_THRESHOLD when cut is outside 0 to 1 or the function takes no cut.
 * Pointers and threads:
 * One thread at a time may call this on a question; other questions may be used on other
 * threads. question is a live question. error is NULL or initialized with
 * THINKTHEN_ERROR_INIT. On a negative return it holds the code and message; passing it again
 * frees what it held, so a reused error leaks nothing. Free it with thinkthen_error_free after
 * its last use.
 */
THINKTHEN_API THINKTHEN_NODISCARD
int32_t thinkthen_question_set_cut(struct thinkthen_question *question,
                                   double cut,
                                   struct thinkthen_error *error);

/**
 * Set a band of probabilities, from low to high, that gives THINKTHEN_UNSURE.
 *
 * Only decide and filter take a band. Returns THINKTHEN_OK, or a negative code with
 * the question unchanged: -THINKTHEN_CODE_USAGE_THRESHOLD when the band is out of order,
 * outside 0 to 1, or the function takes none.
 * Pointers and threads:
 * One thread at a time may call this on a question; other questions may be used on other
 * threads. question is a live question. error is NULL or initialized with
 * THINKTHEN_ERROR_INIT. On a negative return it holds the code and message; passing it again
 * frees what it held, so a reused error leaks nothing. Free it with thinkthen_error_free after
 * its last use.
 */
THINKTHEN_API THINKTHEN_NODISCARD
int32_t thinkthen_question_set_band(struct thinkthen_question *question,
                                    double low,
                                    double high,
                                    struct thinkthen_error *error);

/**
 * Point the question at the part of a JSON record to read, as a JSON Pointer.
 *
 * Returns THINKTHEN_OK, or a negative code with the question unchanged:
 * -THINKTHEN_CODE_USAGE_POINTER when data is not a JSON Pointer, or -THINKTHEN_CODE_USAGE_ABI
 * when the text is not UTF-8.
 * Pointers and threads:
 * One thread at a time may call this on a question; other questions may be used on other
 * threads. question is a live question. data points to len readable bytes, or to a NUL-
 * terminated string when len is THINKTHEN_NUL_TERMINATED; it is copied before return. error is
 * NULL or initialized with THINKTHEN_ERROR_INIT. On a negative return it holds the code and
 * message; passing it again frees what it held, so a reused error leaks nothing. Free it with
 * thinkthen_error_free after its last use.
 */
THINKTHEN_API THINKTHEN_NODISCARD
int32_t thinkthen_question_set_field(struct thinkthen_question *question,
                                     const char *data,
                                     size_t len,
                                     struct thinkthen_error *error);

/**
 * Keep only the top answered rows of a rank question; failed rows are always kept.
 *
 * Returns THINKTHEN_OK, or a negative code with the question unchanged:
 * -THINKTHEN_CODE_USAGE_QUESTION when the question is not rank or top is 0.
 * Pointers and threads:
 * One thread at a time may call this on a question; other questions may be used on other
 * threads. question is a live question. error is NULL or initialized with
 * THINKTHEN_ERROR_INIT. On a negative return it holds the code and message; passing it again
 * frees what it held, so a reused error leaks nothing. Free it with thinkthen_error_free after
 * its last use.
 */
THINKTHEN_API THINKTHEN_NODISCARD
int32_t thinkthen_question_set_top(struct thinkthen_question *question,
                                   size_t top,
                                   struct thinkthen_error *error);

/**
 * Add a copy of child to an annotate question under name.
 *
 * Changing or freeing child afterwards does not change the annotation. Returns THINKTHEN_OK,
 * or a negative code with the question unchanged: -THINKTHEN_CODE_USAGE_QUESTION when the
 * question is not annotate, child is rank or annotate, or child is incomplete;
 * -THINKTHEN_CODE_USAGE_NAME when name is blank or repeated; or -THINKTHEN_CODE_USAGE_ABI when
 * the text is not UTF-8.
 * Pointers and threads:
 * One thread at a time may call this on a question; other questions may be used on other
 * threads. question is a live question. child is a live question no thread changes during the
 * call. name points to len readable bytes, or to a NUL-terminated string when len is
 * THINKTHEN_NUL_TERMINATED; it is copied before return. error is NULL or initialized with
 * THINKTHEN_ERROR_INIT. On a negative return it holds the code and message; passing it again
 * frees what it held, so a reused error leaks nothing. Free it with thinkthen_error_free after
 * its last use.
 */
THINKTHEN_API THINKTHEN_NODISCARD
int32_t thinkthen_question_add_entry(struct thinkthen_question *question,
                                     const char *name,
                                     size_t len,
                                     const struct thinkthen_question *child,
                                     struct thinkthen_error *error);

/**
 * Free a question.
 *
 * Free a question made by any thinkthen_question_* function. NULL is ignored. Calls, toolboxes
 * and annotations made from it keep their own copies.
 * Pointers and threads:
 * Call this once, after every other use of question has returned.
 */
THINKTHEN_API void thinkthen_question_free(struct thinkthen_question *question);

/**
 * Copy a complete question into a new question that changes on its own.
 *
 * Returns THINKTHEN_OK with *out set to a new question, or a negative code with *out set to
 * NULL: -THINKTHEN_CODE_USAGE_QUESTION when source is incomplete. The caller owns *out and
 * frees it with thinkthen_question_free; an old handle in *out is not freed.
 * Pointers and threads:
 * Any thread may call this while no thread changes source. out is writable. error is NULL or
 * initialized with THINKTHEN_ERROR_INIT. On a negative return it holds the code and message;
 * passing it again frees what it held, so a reused error leaks nothing. Free it with
 * thinkthen_error_free after its last use.
 */
THINKTHEN_API THINKTHEN_NODISCARD
int32_t thinkthen_question_clone(const struct thinkthen_question *source,
                                 struct thinkthen_question **out,
                                 struct thinkthen_error *error);

/**
 * Make settings with every default, without reading keys or the environment.
 *
 * Returns THINKTHEN_OK with *out set. The caller owns *out and frees it with
 * thinkthen_settings_free; an old handle in *out is not freed.
 * Pointers and threads:
 * Any thread may call this. out is writable. error is NULL or initialized with
 * THINKTHEN_ERROR_INIT. On a negative return it holds the code and message; passing it again
 * frees what it held, so a reused error leaks nothing. Free it with thinkthen_error_free after
 * its last use.
 */
THINKTHEN_API THINKTHEN_NODISCARD
int32_t thinkthen_settings_new(struct thinkthen_settings **out,
                               struct thinkthen_error *error);

/**
 * Choose the backend, a thinkthen_backend.
 *
 * Returns THINKTHEN_OK, or -THINKTHEN_CODE_USAGE_BACKEND with the settings unchanged for an
 * unknown backend.
 * Pointers and threads:
 * One thread at a time may call this on a settings object; other settings objects may be used
 * on other threads. settings is live. error is NULL or initialized with THINKTHEN_ERROR_INIT.
 * On a negative return it holds the code and message; passing it again frees what it held, so
 * a reused error leaks nothing. Free it with thinkthen_error_free after its last use.
 */
THINKTHEN_API THINKTHEN_NODISCARD
int32_t thinkthen_settings_set_backend(struct thinkthen_settings *settings,
                                       thinkthen_backend backend,
                                       struct thinkthen_error *error);

/**
 * Set the API key; the library never prints or logs it.
 *
 * Without one, the client reads the backend's key variable. Returns THINKTHEN_OK, or a
 * negative code with the settings unchanged: -THINKTHEN_CODE_USAGE_KEY_MISSING for a blank
 * key, or -THINKTHEN_CODE_USAGE_ABI when the text is not UTF-8.
 * Pointers and threads:
 * One thread at a time may call this on a settings object; other settings objects may be used
 * on other threads. settings is live. data points to len readable bytes, or to a NUL-
 * terminated string when len is THINKTHEN_NUL_TERMINATED; it is copied before return. error is
 * NULL or initialized with THINKTHEN_ERROR_INIT. On a negative return it holds the code and
 * message; passing it again frees what it held, so a reused error leaks nothing. Free it with
 * thinkthen_error_free after its last use.
 */
THINKTHEN_API THINKTHEN_NODISCARD
int32_t thinkthen_settings_set_api_key(struct thinkthen_settings *settings,
                                       const char *data,
                                       size_t len,
                                       struct thinkthen_error *error);

/**
 * Set the model name the backend uses.
 *
 * Returns THINKTHEN_OK, or -THINKTHEN_CODE_USAGE_ABI when the text is not UTF-8, with the
 * settings unchanged.
 * Pointers and threads:
 * One thread at a time may call this on a settings object; other settings objects may be used
 * on other threads. settings is live. data points to len readable bytes, or to a NUL-
 * terminated string when len is THINKTHEN_NUL_TERMINATED; it is copied before return. error is
 * NULL or initialized with THINKTHEN_ERROR_INIT. On a negative return it holds the code and
 * message; passing it again frees what it held, so a reused error leaks nothing. Free it with
 * thinkthen_error_free after its last use.
 */
THINKTHEN_API THINKTHEN_NODISCARD
int32_t thinkthen_settings_set_model(struct thinkthen_settings *settings,
                                     const char *data,
                                     size_t len,
                                     struct thinkthen_error *error);

/**
 * Set the backend's base URL.
 *
 * Returns THINKTHEN_OK, or a negative code with the settings unchanged:
 * -THINKTHEN_CODE_USAGE_URL for a URL that is not valid, or -THINKTHEN_CODE_USAGE_ABI when the
 * text is not UTF-8.
 * Pointers and threads:
 * One thread at a time may call this on a settings object; other settings objects may be used
 * on other threads. settings is live. data points to len readable bytes, or to a NUL-
 * terminated string when len is THINKTHEN_NUL_TERMINATED; it is copied before return. error is
 * NULL or initialized with THINKTHEN_ERROR_INIT. On a negative return it holds the code and
 * message; passing it again frees what it held, so a reused error leaks nothing. Free it with
 * thinkthen_error_free after its last use.
 */
THINKTHEN_API THINKTHEN_NODISCARD
int32_t thinkthen_settings_set_url(struct thinkthen_settings *settings,
                                   const char *data,
                                   size_t len,
                                   struct thinkthen_error *error);

/**
 * Set how many records go to the backend in one request.
 *
 * Returns THINKTHEN_OK, or -THINKTHEN_CODE_USAGE_BATCH with the settings unchanged when batch
 * is 0 or too large.
 * Pointers and threads:
 * One thread at a time may call this on a settings object; other settings objects may be used
 * on other threads. settings is live. error is NULL or initialized with THINKTHEN_ERROR_INIT.
 * On a negative return it holds the code and message; passing it again frees what it held, so
 * a reused error leaks nothing. Free it with thinkthen_error_free after its last use.
 */
THINKTHEN_API THINKTHEN_NODISCARD
int32_t thinkthen_settings_set_batch(struct thinkthen_settings *settings,
                                     uint64_t batch,
                                     struct thinkthen_error *error);

/**
 * Set how many times a failed request is retried, the first wait, and each attempt's limit, in
 * milliseconds.
 *
 * Returns THINKTHEN_OK, or -THINKTHEN_CODE_USAGE_SETTINGS with the settings unchanged for
 * values out of range.
 * Pointers and threads:
 * One thread at a time may call this on a settings object; other settings objects may be used
 * on other threads. settings is live. error is NULL or initialized with THINKTHEN_ERROR_INIT.
 * On a negative return it holds the code and message; passing it again frees what it held, so
 * a reused error leaks nothing. Free it with thinkthen_error_free after its last use.
 */
THINKTHEN_API THINKTHEN_NODISCARD
int32_t thinkthen_settings_set_retry(struct thinkthen_settings *settings,
                                     uint32_t max_retries,
                                     uint64_t initial_backoff_ms,
                                     uint64_t attempt_timeout_ms,
                                     struct thinkthen_error *error);

/**
 * Free settings.
 *
 * Free settings. NULL is ignored. Clients opened from them keep their own copy.
 * Pointers and threads:
 * Call this once, after every other use of settings has returned.
 */
THINKTHEN_API void thinkthen_settings_free(struct thinkthen_settings *settings);

/**
 * Copy only the API key from source into destination.
 *
 * Returns THINKTHEN_OK.
 * Pointers and threads:
 * One thread at a time may change destination, and no thread changes source during the call.
 * error is NULL or initialized with THINKTHEN_ERROR_INIT. On a negative return it holds the
 * code and message; passing it again frees what it held, so a reused error leaks nothing. Free
 * it with thinkthen_error_free after its last use.
 */
THINKTHEN_API THINKTHEN_NODISCARD
int32_t thinkthen_settings_copy_api_key(struct thinkthen_settings *destination,
                                        const struct thinkthen_settings *source,
                                        struct thinkthen_error *error);

/**
 * Read settings from JSON; fields left out take their defaults.
 *
 * Returns THINKTHEN_OK with *out set, or a negative code with *out set to NULL:
 * -THINKTHEN_CODE_USAGE_SETTINGS, or another usage code naming the field, for JSON that is not
 * valid settings, or -THINKTHEN_CODE_USAGE_ABI when the text is not UTF-8. The caller owns
 * *out and frees it with thinkthen_settings_free; an old handle in *out is not freed.
 * Pointers and threads:
 * Any thread may call this. data points to len readable bytes, or to a NUL-terminated string
 * when len is THINKTHEN_NUL_TERMINATED; it is copied before return. out is writable. error is
 * NULL or initialized with THINKTHEN_ERROR_INIT. On a negative return it holds the code and
 * message; passing it again frees what it held, so a reused error leaks nothing. Free it with
 * thinkthen_error_free after its last use.
 */
THINKTHEN_API THINKTHEN_NODISCARD
int32_t thinkthen_settings_from_json(const char *data,
                                     size_t len,
                                     struct thinkthen_settings **out,
                                     struct thinkthen_error *error);

/**
 * Set the lifetime HTTP-attempt allowance. Zero prevents all remote sends.
 * Existing clients are unaffected; clones of a newly opened client share its allowance.
 * Pointers and threads:
 * settings is live and exclusively borrowed. error is NULL or initialized.
 */
THINKTHEN_API THINKTHEN_NODISCARD
int32_t thinkthen_settings_set_max_requests(struct thinkthen_settings *settings,
                                            uint64_t max_requests,
                                            struct thinkthen_error *error);

/**
 * Make a cancellation token.
 * Pointers and threads:
 * out is writable; error is NULL or initialized.
 */
THINKTHEN_API THINKTHEN_NODISCARD
int32_t thinkthen_cancel_new(struct thinkthen_cancel **out,
                             struct thinkthen_error *error);

/**
 * Request cancellation from any thread.
 * Pointers and threads:
 * stop is NULL or a live token not freed concurrently.
 */
THINKTHEN_API void thinkthen_cancel_request(const struct thinkthen_cancel *stop);

/**
 * Free the caller's token; copies held by settings and clients stay live.
 * Pointers and threads:
 * stop is NULL or uniquely transferred after its last use.
 */
THINKTHEN_API void thinkthen_cancel_free(struct thinkthen_cancel *stop);

/**
 * Copy a cancellation token into settings.
 * Pointers and threads:
 * settings is exclusive and live; stop is live; error is NULL or initialized.
 */
THINKTHEN_API THINKTHEN_NODISCARD
int32_t thinkthen_settings_set_cancel(struct thinkthen_settings *settings,
                                      const struct thinkthen_cancel *stop,
                                      struct thinkthen_error *error);

/**
 * Make an empty toolbox of named questions.
 *
 * Returns THINKTHEN_OK with *out set. The caller owns *out and frees it with
 * thinkthen_toolbox_free; an old handle in *out is not freed.
 * Pointers and threads:
 * Any thread may call this. out is writable. error is NULL or initialized with
 * THINKTHEN_ERROR_INIT. On a negative return it holds the code and message; passing it again
 * frees what it held, so a reused error leaks nothing. Free it with thinkthen_error_free after
 * its last use.
 */
THINKTHEN_API THINKTHEN_NODISCARD
int32_t thinkthen_toolbox_new(struct thinkthen_toolbox **out,
                              struct thinkthen_error *error);

/**
 * Add a copy of question to the toolbox under name.
 *
 * Returns THINKTHEN_OK, or a negative code with the toolbox unchanged:
 * -THINKTHEN_CODE_USAGE_NAME when name is blank or already used,
 * -THINKTHEN_CODE_USAGE_QUESTION when question is incomplete or annotate, or
 * -THINKTHEN_CODE_USAGE_ABI when the text is not UTF-8.
 * Pointers and threads:
 * One thread at a time may call this on a toolbox; other toolboxs may be used on other
 * threads. question is live and no thread changes it during the call. name points to len
 * readable bytes, or to a NUL-terminated string when len is THINKTHEN_NUL_TERMINATED; it is
 * copied before return. error is NULL or initialized with THINKTHEN_ERROR_INIT. On a negative
 * return it holds the code and message; passing it again frees what it held, so a reused error
 * leaks nothing. Free it with thinkthen_error_free after its last use.
 */
THINKTHEN_API THINKTHEN_NODISCARD
int32_t thinkthen_toolbox_insert(struct thinkthen_toolbox *toolbox,
                                 const char *name,
                                 size_t len,
                                 const struct thinkthen_question *question,
                                 struct thinkthen_error *error);

/**
 * Copy the question named name out of the toolbox.
 *
 * Returns THINKTHEN_OK with *out set, or a negative code with *out set to NULL:
 * -THINKTHEN_CODE_USAGE_NAME when no question has that name, or -THINKTHEN_CODE_USAGE_ABI when
 * the text is not UTF-8. The caller owns *out and frees it with thinkthen_question_free; it
 * outlives the toolbox, and an old handle in *out is not freed.
 * Pointers and threads:
 * Any thread may call this while no thread changes or frees toolbox. name points to len
 * readable bytes, or to a NUL-terminated string when len is THINKTHEN_NUL_TERMINATED; it is
 * copied before return. out is writable. error is NULL or initialized with
 * THINKTHEN_ERROR_INIT. On a negative return it holds the code and message; passing it again
 * frees what it held, so a reused error leaks nothing. Free it with thinkthen_error_free after
 * its last use.
 */
THINKTHEN_API THINKTHEN_NODISCARD
int32_t thinkthen_toolbox_select(const struct thinkthen_toolbox *toolbox,
                                 const char *name,
                                 size_t len,
                                 struct thinkthen_question **out,
                                 struct thinkthen_error *error);

/**
 * Free a toolbox.
 *
 * Free a toolbox. NULL is ignored. Questions selected from it and calls opened from them keep
 * their own copies.
 * Pointers and threads:
 * Call this once, after every other use of toolbox has returned.
 */
THINKTHEN_API void thinkthen_toolbox_free(struct thinkthen_toolbox *toolbox);

/**
 * Read a toolbox from the command's entries JSON, without reading files or running anything.
 *
 * Returns THINKTHEN_OK with *out set, or a negative code with *out set to NULL:
 * -THINKTHEN_CODE_LOCAL_TOOLBOX, -THINKTHEN_CODE_USAGE_NAME or -THINKTHEN_CODE_USAGE_QUESTION
 * for JSON that is not a valid toolbox, or -THINKTHEN_CODE_USAGE_ABI when the text is not
 * UTF-8. The caller owns *out and frees it with thinkthen_toolbox_free; an old handle in *out
 * is not freed.
 * Pointers and threads:
 * Any thread may call this. data points to len readable bytes, or to a NUL-terminated string
 * when len is THINKTHEN_NUL_TERMINATED; it is copied before return. out is writable. error is
 * NULL or initialized with THINKTHEN_ERROR_INIT. On a negative return it holds the code and
 * message; passing it again frees what it held, so a reused error leaks nothing. Free it with
 * thinkthen_error_free after its last use.
 */
THINKTHEN_API THINKTHEN_NODISCARD
int32_t thinkthen_toolbox_from_json(const char *data,
                                    size_t len,
                                    struct thinkthen_toolbox **out,
                                    struct thinkthen_error *error);

/**
 * Copy the question named name out of the toolbox, checking that it asks function.
 *
 * Returns THINKTHEN_OK with *out set, or a negative code with *out set to NULL:
 * -THINKTHEN_CODE_USAGE_NAME when no question has that name, -THINKTHEN_CODE_USAGE_FUNCTION
 * when it asks another function or function is unknown, or -THINKTHEN_CODE_USAGE_ABI when the
 * text is not UTF-8. Every language's toolbox selection refuses in these words. The caller owns *out and frees it with thinkthen_question_free; it
 * outlives the toolbox, and an old handle in *out is not freed.
 * Pointers and threads:
 * Any thread may call this while no thread changes or frees toolbox. name points to len
 * readable bytes, or to a NUL-terminated string when len is THINKTHEN_NUL_TERMINATED; it is
 * copied before return. out is writable. error is NULL or initialized with
 * THINKTHEN_ERROR_INIT. On a negative return it holds the code and message; passing it again
 * frees what it held, so a reused error leaks nothing. Free it with thinkthen_error_free after
 * its last use.
 */
THINKTHEN_API THINKTHEN_NODISCARD
int32_t thinkthen_toolbox_select_as(const struct thinkthen_toolbox *toolbox,
                                    const char *name,
                                    size_t len,
                                    thinkthen_function function,
                                    struct thinkthen_question **out,
                                    struct thinkthen_error *error);

/**
 * Write the toolbox in the command's entries JSON to *out.
 *
 * Returns THINKTHEN_OK with *out written, or -THINKTHEN_CODE_INTERNAL_BUG with *out empty.
 * *out is a new buffer the caller owns; free it with thinkthen_buffer_free. The old contents
 * of *out are not freed, so free a buffer before passing it again.
 * Pointers and threads:
 * Any thread may call this while no thread changes or frees toolbox. out is writable. error is
 * NULL or initialized with THINKTHEN_ERROR_INIT. On a negative return it holds the code and
 * message; passing it again frees what it held, so a reused error leaks nothing. Free it with
 * thinkthen_error_free after its last use.
 */
THINKTHEN_API THINKTHEN_NODISCARD
int32_t thinkthen_toolbox_to_json(const struct thinkthen_toolbox *toolbox,
                                  struct thinkthen_buffer *out,
                                  struct thinkthen_error *error);

/**
 * Write the question's thinkthen_function to *out.
 *
 * Returns THINKTHEN_OK with *out written. It works on an incomplete question too.
 * Pointers and threads:
 * Any thread may call this while no thread changes or frees question. out is writable. error
 * is NULL or initialized with THINKTHEN_ERROR_INIT. On a negative return it holds the code and
 * message; passing it again frees what it held, so a reused error leaks nothing. Free it with
 * thinkthen_error_free after its last use.
 */
THINKTHEN_API THINKTHEN_NODISCARD
int32_t thinkthen_question_function(const struct thinkthen_question *question,
                                    thinkthen_function *out,
                                    struct thinkthen_error *error);

/**
 * Borrow detail values. Missing detail writes a count of zero in every state.
 * Pointers and threads:
 * row is live; out and count are writable; error is NULL or initialized.
 */
THINKTHEN_API THINKTHEN_NODISCARD
int32_t thinkthen_row_detail_labels(const struct thinkthen_row *row,
                                    const struct thinkthen_probability **out,
                                    size_t *count,
                                    struct thinkthen_error *error);

/**
 * Borrow detail values. Missing detail writes a count of zero in every state.
 * Pointers and threads:
 * row is live; out and count are writable; error is NULL or initialized.
 */
THINKTHEN_API THINKTHEN_NODISCARD
int32_t thinkthen_row_detail_levels(const struct thinkthen_row *row,
                                    const double **out,
                                    size_t *count,
                                    struct thinkthen_error *error);

/**
 * Borrow complete recognition detail. Missing detail has both counts zero in every state.
 * Pointers and threads:
 * row is live; out is writable; error is NULL or initialized.
 */
THINKTHEN_API THINKTHEN_NODISCARD
int32_t thinkthen_row_detail_pieces(const struct thinkthen_row *row,
                                    struct thinkthen_recognition_detail *out,
                                    struct thinkthen_error *error);

/**
 * Borrow detail values. Missing detail writes a count of zero in every state.
 * Pointers and threads:
 * row is live; out and count are writable; error is NULL or initialized.
 */
THINKTHEN_API THINKTHEN_NODISCARD
int32_t thinkthen_row_detail_pairs(const struct thinkthen_row *row,
                                   const struct thinkthen_relation **out,
                                   size_t *count,
                                   struct thinkthen_error *error);

/**
 * Borrow the row's NUL-terminated display text, valid until the row is freed or filled again.
 * Pointers and threads:
 * row is NULL or an initialized live row, with no concurrent mutation.
 */
THINKTHEN_API const char *thinkthen_row_string(const struct thinkthen_row *row);

/**
 * Borrow the error's NUL-terminated code-and-message display until it is freed or filled again.
 * Pointers and threads:
 * error is NULL or an initialized live error, with no concurrent mutation.
 */
THINKTHEN_API const char *thinkthen_error_string(const struct thinkthen_error *error);

/**
 * Return a failed row's code, including the first failed form entry; uncertainty is success.
 * Pointers and threads:
 * row is live and initialized; error is NULL or an initialized exclusive error slot.
 */
THINKTHEN_API THINKTHEN_NODISCARD
int32_t thinkthen_row_err_if_failed(const struct thinkthen_row *row,
                                    struct thinkthen_error *error);

/**
 * Read a typed row field. Missing answers leave the output unchanged.
 * Pointers and threads:
 * row is live; out is writable and error is NULL or initialized.
 */
THINKTHEN_API THINKTHEN_NODISCARD
int32_t thinkthen_row_answer_score(const struct thinkthen_row *row,
                                   double *out,
                                   struct thinkthen_error *error);

/**
 * Read a typed row field. Missing answers leave the output unchanged.
 * Pointers and threads:
 * row is live; out is writable and error is NULL or initialized.
 */
THINKTHEN_API THINKTHEN_NODISCARD
int32_t thinkthen_row_answer_rank(const struct thinkthen_row *row,
                                  uint64_t *out,
                                  struct thinkthen_error *error);

/**
 * Read a typed row field. Missing answers leave the output unchanged.
 * Pointers and threads:
 * row is live; out is writable and error is NULL or initialized.
 */
THINKTHEN_API THINKTHEN_NODISCARD
int32_t thinkthen_row_answer_span(const struct thinkthen_row *row,
                                  struct thinkthen_span *out,
                                  struct thinkthen_error *error);

/**
 * Read a typed row field. Missing answers leave the output unchanged.
 * Pointers and threads:
 * row is live; out is writable and error is NULL or initialized.
 */
THINKTHEN_API THINKTHEN_NODISCARD
int32_t thinkthen_row_id(const struct thinkthen_row *row,
                         struct thinkthen_id *out,
                         struct thinkthen_error *error);

/**
 * Read a decide answer into a bool, leaving it unchanged when there is no answer.
 * Pointers and threads:
 * row is initialized and live; out is writable and error is NULL or initialized.
 */
THINKTHEN_API THINKTHEN_NODISCARD
int32_t thinkthen_row_answer_bool(const struct thinkthen_row *row,
                                  bool *out,
                                  struct thinkthen_error *error);

/**
 * Read the chosen word's zero-based position in the admitted word array.
 * Pointers and threads:
 * row is initialized and live; out is writable and error is NULL or initialized.
 */
THINKTHEN_API THINKTHEN_NODISCARD
int32_t thinkthen_row_answer_choice(const struct thinkthen_row *row,
                                    int32_t *out,
                                    struct thinkthen_error *error);

/**
 * Borrow a choose row's chosen word until the row is freed or filled again.
 *
 * Returns THINKTHEN_OK with *out written; THINKTHEN_UNSURE with *out unchanged when the row is
 * not sure; or a negative code with *out unchanged: the record's own code when the row failed,
 * -THINKTHEN_CODE_USAGE_FUNCTION when the row is another function's.
 * Pointers and threads:
 * row is live; out is writable and error is NULL or initialized.
 */
THINKTHEN_API THINKTHEN_NODISCARD
int32_t thinkthen_row_answer_choice_text(const struct thinkthen_row *row,
                                         struct thinkthen_text *out,
                                         struct thinkthen_error *error);

/**
 * Borrow a tag row's applied labels, in the answer's order, until the row is freed or filled
 * again; a count of 0 is a real answer.
 *
 * Returns THINKTHEN_OK with *out and *count written; THINKTHEN_UNSURE with both unchanged when
 * the row is not sure; or a negative code with both unchanged: the record's own code when the
 * row failed, -THINKTHEN_CODE_USAGE_FUNCTION when the row is another function's.
 * Pointers and threads:
 * row is live; out and count are writable; error is NULL or initialized.
 */
THINKTHEN_API THINKTHEN_NODISCARD
int32_t thinkthen_row_answer_tag_labels(const struct thinkthen_row *row,
                                        const struct thinkthen_text **out,
                                        size_t *count,
                                        struct thinkthen_error *error);

/**
 * Borrow which question, backend and model gave the row, until the row is freed or filled
 * again.
 *
 * Returns THINKTHEN_OK with *out written, or -THINKTHEN_CODE_USAGE_ABI with *out unchanged for
 * an annotation entry, which has no source.
 * Pointers and threads:
 * row is live; out is writable and error is NULL or initialized.
 */
THINKTHEN_API THINKTHEN_NODISCARD
int32_t thinkthen_row_source(const struct thinkthen_row *row,
                             struct thinkthen_source *out,
                             struct thinkthen_error *error);

/**
 * Borrow the run's name; out->data is NULL when the run has none.
 *
 * Returns THINKTHEN_OK with *out written, or -THINKTHEN_CODE_USAGE_ABI with *out unchanged for
 * an annotation entry. The view lasts until the row is freed or filled again.
 * Pointers and threads:
 * row is live; out is writable and error is NULL or initialized.
 */
THINKTHEN_API THINKTHEN_NODISCARD
int32_t thinkthen_row_source_name(const struct thinkthen_row *row,
                                  struct thinkthen_text *out,
                                  struct thinkthen_error *error);

/**
 * Write 1 to *out when the row carries detail, even an empty list, and 0 when it does not.
 *
 * Returns THINKTHEN_OK with *out written. A failed row has no detail.
 * Pointers and threads:
 * row is live; out is writable and error is NULL or initialized.
 */
THINKTHEN_API THINKTHEN_NODISCARD
int32_t thinkthen_row_has_detail(const struct thinkthen_row *row,
                                 uint8_t *out,
                                 struct thinkthen_error *error);

/**
 * Read one bool for every admitted tag label, in its original order.
 * Pointers and threads:
 * row is initialized and live; out holds count writable bools; error is NULL or initialized.
 */
THINKTHEN_API THINKTHEN_NODISCARD
int32_t thinkthen_row_answer_tags(const struct thinkthen_row *row,
                                  bool *out,
                                  size_t count,
                                  struct thinkthen_error *error);

/**
 * Borrow the contiguous answer list until the row is freed or filled again.
 * Pointers and threads:
 * row is live; out and count are writable; error is NULL or initialized.
 */
THINKTHEN_API THINKTHEN_NODISCARD
int32_t thinkthen_row_answer_names(const struct thinkthen_row *row,
                                   const struct thinkthen_name **out,
                                   size_t *count,
                                   struct thinkthen_error *error);

/**
 * Borrow the contiguous answer list until the row is freed or filled again.
 * Pointers and threads:
 * row is live; out and count are writable; error is NULL or initialized.
 */
THINKTHEN_API THINKTHEN_NODISCARD
int32_t thinkthen_row_answer_relations(const struct thinkthen_row *row,
                                       const struct thinkthen_relation **out,
                                       size_t *count,
                                       struct thinkthen_error *error);

/**
 * Borrow every name in a relate row's detail, including names without a relation.
 * Pointers and threads:
 * row is live; out and count are writable, error is NULL or initialized.
 */
THINKTHEN_API THINKTHEN_NODISCARD
int32_t thinkthen_row_detail_names(const struct thinkthen_row *row,
                                   const struct thinkthen_name **out,
                                   size_t *count,
                                   struct thinkthen_error *error);

/**
 * Copy a named form entry into an independently owned row.
 * Pointers and threads:
 * row is live; name is readable; out and error are initialized exclusive output slots.
 */
THINKTHEN_API THINKTHEN_NODISCARD
int32_t thinkthen_row_answer_entry(const struct thinkthen_row *row,
                                   const char *name,
                                   size_t len,
                                   struct thinkthen_row *out,
                                   struct thinkthen_error *error);

/**
 * Ask a yes-or-no question about one text, and write the answer to *answer.
 *
 * Returns THINKTHEN_OK with *answer written (the default cut never gives THINKTHEN_UNSURE), or
 * a negative thinkthen_code with *answer unchanged:
 * -THINKTHEN_CODE_RECORD_EMPTY for empty or blank text (never sent to the backend), a
 * usage code for a bad argument, or a backend code.
 * Record text that is not UTF-8 returns -THINKTHEN_CODE_RECORD_INVALID.
 * Question and option strings that are not UTF-8 return -THINKTHEN_CODE_USAGE_ABI.
 * Pointers and threads:
 * Any thread may call this, and threads may share the client. question is a NUL-terminated
 * string. text points to len readable bytes (or a NUL-terminated string with
 * THINKTHEN_NUL_TERMINATED). answer is writable. error is NULL or initialized with
 * THINKTHEN_ERROR_INIT. On a negative return it holds the code and message; passing it
 * again frees what it held, so a reused error leaks nothing. Free it with
 * thinkthen_error_free after its last use.
 */
THINKTHEN_API THINKTHEN_NODISCARD
int32_t thinkthen_decide(const struct thinkthen_client *client,
                         const char *question,
                         const char *text,
                         size_t len,
                         bool *answer,
                         struct thinkthen_error *error);

/**
 * Fill error with the shared usage.question error, for a binding that cannot convert its own
 * question.
 *
 * Returns -THINKTHEN_CODE_USAGE_QUESTION.
 * Pointers and threads:
 * Any thread may call this. error is NULL or initialized with THINKTHEN_ERROR_INIT. On a
 * negative return it holds the code and message; passing it again frees what it held, so a
 * reused error leaks nothing. Free it with thinkthen_error_free after its last use.
 */
THINKTHEN_API THINKTHEN_NODISCARD int32_t thinkthen_question_conversion_error(struct thinkthen_error *error);

/**
 * Return the loaded library's binary interface version.
 *
 * THINKTHEN_ABI_MAJOR is in the high 16 bits and THINKTHEN_ABI_MINOR in the low 16. Pass it
 * with THINKTHEN_ABI_VERSION to thinkthen_abi_compatible. Any thread may call this.
 */
THINKTHEN_API uint32_t thinkthen_abi_version(void);

/**
 * Return 1 when a library with binary interface actual serves a caller built for required, and
 * 0 when not.
 *
 * The major versions must match, and actual's minor must be at least required's. Any thread
 * may call this.
 */
THINKTHEN_API uint8_t thinkthen_abi_compatible(uint32_t required, uint32_t actual);

/**
 * Return the loaded library's version, the X.Y.Z of its release.
 *
 * The string is NUL-terminated and lasts for the whole process; never free it. Compare it with
 * THINKTHEN_VERSION. Any thread may call this.
 */
THINKTHEN_API const char *thinkthen_version(void);

/**
 * Return a code's dotted name, such as "record.empty", or NULL for an unknown code.
 *
 * value may be positive or negative. The string is NUL-terminated and lasts for the whole
 * process; never free it. Any thread may call this.
 */
THINKTHEN_API const char *thinkthen_code_name(int32_t value);

/**
 * Return a code's family, such as "record", or NULL for an unknown code or 0.
 *
 * The string is NUL-terminated and lasts for the whole process; never free it. Any thread may
 * call this.
 */
THINKTHEN_API const char *thinkthen_code_family(int32_t value);

/**
 * Return what a caller does about a code, its class: "usage", "setup", "backend", "record",
 * "cancelled" or "internal", or NULL for an unknown code or 0.
 *
 * value may be positive or negative. Every code has exactly one class. The string is
 * NUL-terminated and lasts for the whole process; never free it. Any thread may call this.
 */
THINKTHEN_API const char *thinkthen_code_class(int32_t value);

/**
 * Open a client from settings, or from the environment when settings is NULL.
 *
 * With NULL settings, THINKTHEN_BACKEND picks the backend and the backend's own variables give
 * the key and URL. THINKTHEN_MAX_REQUESTS supplies the client allowance only on this
 * explicitly from-environment path. The client copies the settings, so they may be freed at once. Returns
 * THINKTHEN_OK with *out set, or a negative code with *out set to NULL:
 * -THINKTHEN_CODE_USAGE_BACKEND for an unknown THINKTHEN_BACKEND,
 * -THINKTHEN_CODE_USAGE_KEY_MISSING when the backend needs a key and none is set, or another
 * usage code for settings that are not valid. The caller owns *out and frees it with
 * thinkthen_client_free; an old handle in *out is not freed.
 * Pointers and threads:
 * Any thread may call this. settings is NULL or live, and no thread changes it during the
 * call. out is writable. error is NULL or initialized with THINKTHEN_ERROR_INIT. On a negative
 * return it holds the code and message; passing it again frees what it held, so a reused error
 * leaks nothing. Free it with thinkthen_error_free after its last use.
 */
THINKTHEN_API THINKTHEN_NODISCARD
int32_t thinkthen_client_open(const struct thinkthen_settings *settings,
                              struct thinkthen_client **out,
                              struct thinkthen_error *error);

/**
 * Free a client.
 *
 * Free a client. NULL is ignored. Calls opened from it and not yet freed keep running on
 * their own. A general call freed while its thread still ran is waited for: this returns once
 * that thread has ended, which for an audit is its end.
 * Pointers and threads:
 * Call this once, after every other use of client has returned.
 */
THINKTHEN_API void thinkthen_client_free(struct thinkthen_client *client);

/**
 * Open a streaming call that asks question about each record you send.
 *
 * offsets is a thinkthen_offset; C uses THINKTHEN_OFFSET_UTF8. name, when not NULL, names the
 * run in each row's source; a present empty name is refused. Read the call with
 * thinkthen_call_next. Returns THINKTHEN_OK with *out set, or a negative code with *out set to
 * NULL: -THINKTHEN_CODE_USAGE_QUESTION for an incomplete question, -THINKTHEN_CODE_USAGE_NAME
 * for a bad name, -THINKTHEN_CODE_USAGE_OFFSETS for an unknown offsets unit, or
 * -THINKTHEN_CODE_USAGE_ABI when the text is not UTF-8. The caller owns *out and frees it with
 * thinkthen_call_free; an old handle in *out is not freed.
 * Pointers and threads:
 * Any thread may call this while no thread changes question. client and question are live;
 * both may be freed after return. name is NULL or points to a readable thinkthen_text. out is
 * writable. error is NULL or initialized with THINKTHEN_ERROR_INIT. On a negative return it
 * holds the code and message; passing it again frees what it held, so a reused error leaks
 * nothing. Free it with thinkthen_error_free after its last use.
 */
THINKTHEN_API THINKTHEN_NODISCARD
int32_t thinkthen_call_open_question(const struct thinkthen_client *client,
                                     const struct thinkthen_question *question,
                                     const struct thinkthen_text *name,
                                     thinkthen_offset offsets,
                                     struct thinkthen_call **out,
                                     struct thinkthen_error *error);

/**
 * Send one text record to a call.
 *
 * Send only after thinkthen_call_next returns THINKTHEN_NEEDS_INPUT. Returns THINKTHEN_OK, or
 * -THINKTHEN_CODE_USAGE_ABI when the call is not waiting for input. Text that is not UTF-8 is
 * sent as a record that fails as record.invalid, and blank text fails as record.empty; neither
 * reaches the backend.
 * Pointers and threads:
 * One thread at a time drives call; thinkthen_call_cancel may run on any thread. data points
 * to len readable bytes, or to a NUL-terminated string when len is THINKTHEN_NUL_TERMINATED;
 * it is copied before return. error is NULL or initialized with THINKTHEN_ERROR_INIT. On a
 * negative return it holds the code and message; passing it again frees what it held, so a
 * reused error leaks nothing. Free it with thinkthen_error_free after its last use.
 */
THINKTHEN_API THINKTHEN_NODISCARD
int32_t thinkthen_call_send_text(struct thinkthen_call *call,
                                 const char *data,
                                 size_t len,
                                 struct thinkthen_error *error);

/**
 * Send one JSON record to a call.
 *
 * Send only after thinkthen_call_next returns THINKTHEN_NEEDS_INPUT. Returns THINKTHEN_OK, or
 * -THINKTHEN_CODE_USAGE_ABI when the call is not waiting for input. JSON that is not valid is
 * sent as a record that fails as record.json.
 * Pointers and threads:
 * One thread at a time drives call; thinkthen_call_cancel may run on any thread. data points
 * to len readable bytes, or to a NUL-terminated string when len is THINKTHEN_NUL_TERMINATED;
 * it is copied before return. error is NULL or initialized with THINKTHEN_ERROR_INIT. On a
 * negative return it holds the code and message; passing it again frees what it held, so a
 * reused error leaks nothing. Free it with thinkthen_error_free after its last use.
 */
THINKTHEN_API THINKTHEN_NODISCARD
int32_t thinkthen_call_send_json(struct thinkthen_call *call,
                                 const char *data,
                                 size_t len,
                                 struct thinkthen_error *error);

/**
 * Send a missing value, such as a SQL NULL, to a call.
 *
 * Send only after thinkthen_call_next returns THINKTHEN_NEEDS_INPUT. Returns THINKTHEN_OK, or
 * -THINKTHEN_CODE_USAGE_ABI when the call is not waiting for input. It fails as record.missing
 * without a backend request.
 * Pointers and threads:
 * One thread at a time drives call; thinkthen_call_cancel may run on any thread. error is NULL
 * or initialized with THINKTHEN_ERROR_INIT. On a negative return it holds the code and
 * message; passing it again frees what it held, so a reused error leaks nothing. Free it with
 * thinkthen_error_free after its last use.
 */
THINKTHEN_API THINKTHEN_NODISCARD
int32_t thinkthen_call_send_missing(struct thinkthen_call *call,
                                    struct thinkthen_error *error);

/**
 * Send a value the host could not convert to a call.
 *
 * Send only after thinkthen_call_next returns THINKTHEN_NEEDS_INPUT. Returns THINKTHEN_OK, or
 * -THINKTHEN_CODE_USAGE_ABI when the call is not waiting for input. It fails as record.invalid
 * without a backend request.
 * Pointers and threads:
 * One thread at a time drives call; thinkthen_call_cancel may run on any thread. error is NULL
 * or initialized with THINKTHEN_ERROR_INIT. On a negative return it holds the code and
 * message; passing it again frees what it held, so a reused error leaks nothing. Free it with
 * thinkthen_error_free after its last use.
 */
THINKTHEN_API THINKTHEN_NODISCARD
int32_t thinkthen_call_send_invalid(struct thinkthen_call *call,
                                    struct thinkthen_error *error);

/**
 * Say no more records are coming.
 *
 * Rows already sent still arrive; thinkthen_call_next returns THINKTHEN_END after the last. It
 * returns at once.
 * Pointers and threads:
 * One thread at a time drives call; thinkthen_call_cancel may run on any thread. call is live.
 */
THINKTHEN_API void thinkthen_call_end_input(struct thinkthen_call *call);

/**
 * Read the call's next event: a row, a request for input, or the end.
 *
 * Returns THINKTHEN_OK with the next row in *out; THINKTHEN_NEEDS_INPUT when a streaming call
 * waits for a send or thinkthen_call_end_input; THINKTHEN_END when every row is read; or a
 * negative code for the call as a whole, such as -THINKTHEN_CODE_LOCAL_CANCELLED. A record
 * that fails is still THINKTHEN_OK: its row has status THINKTHEN_STATUS_FAILED and its own
 * code, and reading goes on. *out is empty unless the return is THINKTHEN_OK. A row's
 * input comes from thinkthen_row_original. After a call-level error, every later read returns
 * that same error until the call is freed; a failed call never returns THINKTHEN_END.
 * Pointers and threads:
 * One thread at a time drives call; thinkthen_call_cancel may run on any thread. out is
 * initialized with THINKTHEN_ROW_INIT. Passing it again frees the row it held, so a reused row
 * leaks nothing; free it with thinkthen_row_free after its last use. error is NULL or
 * initialized with THINKTHEN_ERROR_INIT. On a negative return it holds the code and message;
 * passing it again frees what it held, so a reused error leaks nothing. Free it with
 * thinkthen_error_free after its last use.
 */
THINKTHEN_API THINKTHEN_NODISCARD
int32_t thinkthen_call_next(struct thinkthen_call *call,
                            struct thinkthen_row *out,
                            struct thinkthen_error *error);

/**
 * Read the next kept record of a filter call, skipping the records it drops.
 *
 * A single cut keeps answered-yes records and skips answered-no records.
 * thinkthen_call_next stays the internal adapter view of every row. Returns THINKTHEN_OK with *row
 * holding a kept row (thinkthen_row_original gives its input); THINKTHEN_NEEDS_INPUT when a
 * streaming call waits for a send; THINKTHEN_END when every record is judged; or a negative
 * code. Every kept record is returned before one terminal error summarizing all failed
 * records. Read their owned rows with thinkthen_call_next_failed. The terminal error leaves
 * *row empty; further kept reads return THINKTHEN_END.
 * -THINKTHEN_CODE_USAGE_FUNCTION means the call is not a filter call.
 * Pointers and threads:
 * One thread at a time drives call; thinkthen_call_cancel may run on any thread. row is
 * initialized with THINKTHEN_ROW_INIT. Passing it again frees the row it held, so a reused row
 * leaks nothing; free it with thinkthen_row_free after its last use. error is NULL or
 * initialized with THINKTHEN_ERROR_INIT. On a negative return it holds the code and message;
 * passing it again frees what it held, so a reused error leaks nothing. Free it with
 * thinkthen_error_free after its last use.
 */
THINKTHEN_API THINKTHEN_NODISCARD
int32_t thinkthen_call_next_kept(struct thinkthen_call *call,
                                 struct thinkthen_row *row,
                                 struct thinkthen_error *error);

/**
 * Read the next failed result retained by a filter's kept-record operation.
 *
 * Returns THINKTHEN_OK with *row written, or THINKTHEN_END when no retained failures remain.
 * Reading failures performs no backend work. A retained row owns its original record and
 * remains valid after the call is freed. -THINKTHEN_CODE_USAGE_FUNCTION refuses non-filter calls.
 * Pointers and threads:
 * One thread at a time drives call. row is initialized with THINKTHEN_ROW_INIT; passing it
 * again frees its previous contents. error is NULL or initialized with THINKTHEN_ERROR_INIT.
 * Free row and error after their last use, with thinkthen_row_free and thinkthen_error_free.
 */
THINKTHEN_API THINKTHEN_NODISCARD
int32_t thinkthen_call_next_failed(struct thinkthen_call *call,
                                   struct thinkthen_row *row,
                                   struct thinkthen_error *error);

/**
 * Ask a call to stop.
 *
 * It returns at once. Once the call stops, thinkthen_call_next returns
 * -THINKTHEN_CODE_LOCAL_CANCELLED, and a wait on the call's events wakes.
 * Pointers and threads:
 * Any thread may call this, also while another thread drives call. call is live until every
 * such call returns.
 */
THINKTHEN_API void thinkthen_call_cancel(struct thinkthen_call *call);

/**
 * Cancel and free a call.
 *
 * Free a call. NULL is ignored. It does not wait for a backend request in flight. Rows already
 * read stay valid.
 * Pointers and threads:
 * Call this once, after every other use of call, including thinkthen_call_cancel, has
 * returned.
 */
THINKTHEN_API void thinkthen_call_free(struct thinkthen_call *call);

/**
 * Free a buffer's contents and leave it empty.
 *
 * NULL and an empty buffer are ignored, so a freed buffer may be freed again.
 * Pointers and threads:
 * Call this after the last read of buffer.
 */
THINKTHEN_API void thinkthen_buffer_free(struct thinkthen_buffer *buffer);

/**
 * Free an error's message and leave it empty.
 *
 * NULL, an empty error and an error not initialized with THINKTHEN_ERROR_INIT are ignored, so
 * a freed error may be freed again or passed again.
 * Pointers and threads:
 * Call this after the last read of error.
 */
THINKTHEN_API void thinkthen_error_free(struct thinkthen_error *error);

/**
 * Free a row's contents and leave it empty.
 *
 * NULL, an empty row and a row not initialized with THINKTHEN_ROW_INIT are ignored, so a freed
 * row may be freed again or passed again. Views borrowed from the row end here.
 * Pointers and threads:
 * Call this after the last read of row and its views.
 */
THINKTHEN_API void thinkthen_row_free(struct thinkthen_row *row);

/**
 * Open a call that asks question about count records.
 *
 * name works as in thinkthen_call_open_question. Read the call with thinkthen_call_next; it
 * never returns THINKTHEN_NEEDS_INPUT. Returns THINKTHEN_OK with *out set, or a negative code
 * with *out set to NULL: -THINKTHEN_CODE_USAGE_QUESTION for an incomplete question,
 * -THINKTHEN_CODE_USAGE_NAME for a bad name, -THINKTHEN_CODE_USAGE_RECORD_KIND for an unknown
 * record kind, -THINKTHEN_CODE_USAGE_ABI for a bad record size or stride, or
 * -THINKTHEN_CODE_USAGE_OFFSETS for an unknown offsets unit. The caller owns *out and frees it
 * with thinkthen_call_free; an old handle in *out is not freed.
 * Pointers and threads:
 * Any thread may call this while no thread changes question. client and question are live.
 * records points to count readable thinkthen_record values, each record_stride bytes apart and
 * each with struct_size set, whose bytes are copied before return. name is NULL or points to a
 * readable thinkthen_text. out is writable. error is NULL or initialized with
 * THINKTHEN_ERROR_INIT. On a negative return it holds the code and message; passing it again
 * frees what it held, so a reused error leaks nothing. Free it with thinkthen_error_free after
 * its last use.
 */
THINKTHEN_API THINKTHEN_NODISCARD
int32_t thinkthen_call_open_records_question(const struct thinkthen_client *client,
                                             const struct thinkthen_question *question,
                                             const struct thinkthen_text *name,
                                             const struct thinkthen_record_input *records,
                                             size_t count,
                                             size_t record_stride,
                                             thinkthen_offset offsets,
                                             struct thinkthen_call **out,
                                             struct thinkthen_error *error);

/**
 * Open a C collection call. Filter calls are read only with thinkthen_call_next_kept.
 * Pointers and threads:
 * client and question are live; records holds count readable inputs. out is writable;
 * error is NULL or initialized. The records and question are copied before return.
 */
THINKTHEN_API THINKTHEN_NODISCARD
int32_t thinkthen_call_open(const struct thinkthen_client *client,
                            const struct thinkthen_question *question,
                            const struct thinkthen_record_input *records,
                            size_t count,
                            struct thinkthen_call **out,
                            struct thinkthen_error *error);

/**
 * Open a client for the general call from options JSON.
 *
 * options is an object: "language" names the caller's language, such as "go", so hints in
 * errors name its functions; "offsets" is the unit text positions count in, such as "utf8" or
 * "utf16"; and "settings", when present, holds the client settings. Without "settings", the
 * environment chooses them, as for thinkthen_client_open with NULL settings. Three optional
 * members limit the client's general calls, for a host that runs other people's requests:
 * "operations" lists the operations they may run, such as ["ask", "describe"];
 * "allow_shell": false refuses a request that asks to start a program; and
 * "other_backends": false keeps calls to the backend the client was opened with, reading no
 * other backend's settings or key. A missing member allows everything it governs: every
 * operation, programs, or other backends. So a host that runs other people's requests sets
 * all three; listing "experiment" still lets a request start a program unless "allow_shell"
 * is false. null for any of them is refused, never read as no limit. They limit only the
 * general calls this client opens, not the older typed functions given the same client.
 * "max_request_bytes", a positive whole number, lowers or raises the most bytes a request may
 * hold, 64 MiB unless set; a larger request fails with -THINKTHEN_CODE_USAGE_QUESTION before
 * it is read. A call the first three refuse fails with
 * -THINKTHEN_CODE_USAGE_NOT_ALLOWED before it reads a file, writes a file, starts a program or
 * sends a request, and describe lists only the operations they allow. Returns
 * THINKTHEN_OK with *out set, or a negative code with *out set to NULL and the error's JSON in
 * *error: -THINKTHEN_CODE_USAGE_SETTINGS for options that are not valid, another usage code
 * for settings that are not valid, or -THINKTHEN_CODE_USAGE_ABI when the text is not UTF-8 or
 * out is NULL. Free *out with thinkthen_client_free.
 * Pointers and threads:
 * Any thread may call this. options points to len readable bytes, or to a NUL-terminated
 * string when len is THINKTHEN_NUL_TERMINATED; it is copied before return. out is writable.
 * error is NULL or a writable buffer; it is overwritten, not freed.
 */
THINKTHEN_API THINKTHEN_NODISCARD
int32_t thinkthen_general_client_open(const char *options,
                                      size_t len,
                                      struct thinkthen_client **out,
                                      struct thinkthen_buffer *error);

/**
 * Open a general call from request JSON, such as {"operation": "describe"}.
 *
 * The request names its operation; {"operation": "describe"} lists every operation with the
 * schemas of its request and results, the error codes with their classes, and the interface
 * version. client may be NULL for an operation that needs no backend, such as describe or
 * admit, which checks a request as opening it would and runs nothing. With no client, the
 * request may name the caller's "language", as a client's options do, such as "r", so hints
 * name its functions; without one they name C's. With a client, its own language words them
 * and a request may not name one. Returns THINKTHEN_OK with *out set, or a negative code with *out set
 * to NULL and the error's JSON in *error: a usage code for a request that is not valid, the
 * client's set-up error, or -THINKTHEN_CODE_USAGE_ABI when the text is not UTF-8, out is
 * NULL, or the operation needs a client and client is NULL. Free *out with
 * thinkthen_general_free.
 * Pointers and threads:
 * Any thread may call this. client is NULL or live, and may be freed after return. request
 * points to len readable bytes, or to a NUL-terminated string when len is
 * THINKTHEN_NUL_TERMINATED; it is copied before return. out is writable. error is NULL or a
 * writable buffer; it is overwritten, not freed.
 */
THINKTHEN_API THINKTHEN_NODISCARD
int32_t thinkthen_general_open(const struct thinkthen_client *client,
                               const char *request,
                               size_t len,
                               struct thinkthen_general **out,
                               struct thinkthen_buffer *error);

/**
 * Send one record, as one JSON value, to a general call.
 *
 * A record is what one entry of a request's "records" holds: a string is text, null is a
 * missing value, and any other value is a JSON record. A "field" selects a member of an object
 * record; a string holds none, so it ignores the field and is judged as its text. Send only after
 * thinkthen_general_next returns THINKTHEN_NEEDS_INPUT. Returns THINKTHEN_OK, or
 * -THINKTHEN_CODE_USAGE_ABI with the error's JSON in *error when the call is not waiting for
 * input. Bytes that are not valid JSON or not UTF-8 are sent as a record that fails in its own
 * row.
 * Pointers and threads:
 * One thread at a time drives call; thinkthen_general_cancel may run on any thread. record
 * points to len readable bytes, or to a NUL-terminated string when len is
 * THINKTHEN_NUL_TERMINATED; it is copied before return. error is NULL or a writable buffer; it
 * is overwritten, not freed.
 */
THINKTHEN_API THINKTHEN_NODISCARD
int32_t thinkthen_general_send(struct thinkthen_general *call,
                               const char *record,
                               size_t len,
                               struct thinkthen_buffer *error);

/**
 * Say no more records are coming to a general call.
 *
 * Results already due still arrive; thinkthen_general_next returns THINKTHEN_END after the
 * last. It returns at once. NULL is ignored.
 * Pointers and threads:
 * One thread at a time drives call; thinkthen_general_cancel may run on any thread.
 */
THINKTHEN_API void thinkthen_general_end_input(struct thinkthen_general *call);

/**
 * Read a general call's next result: one JSON value, a request for input, or the end.
 *
 * Returns THINKTHEN_OK with the result's JSON in *result; THINKTHEN_NEEDS_INPUT when the call
 * waits for thinkthen_general_send or thinkthen_general_end_input; THINKTHEN_END when every
 * result is read; or a negative code with the error's JSON in *error. A record that fails is
 * still a result: a row with status "failed", and reading goes on. The error JSON holds
 * "code", "family", "class" and "message", "http_status" when the backend sent one, and
 * "failed", the failed rows, when a kept-only filter ends with the one error naming them.
 * After a call's error, every later read returns that same error, except that a kept-only
 * filter's error is read once and then THINKTHEN_END follows.
 * Pointers and threads:
 * One thread at a time drives call; thinkthen_general_cancel may run on any thread. result is
 * a writable buffer and error is NULL or a writable buffer; both are overwritten, not freed,
 * so free each after its last use with thinkthen_buffer_free.
 */
THINKTHEN_API THINKTHEN_NODISCARD
int32_t thinkthen_general_next(struct thinkthen_general *call,
                               struct thinkthen_buffer *result,
                               struct thinkthen_buffer *error);

/**
 * Read a general call's next result as thinkthen_general_next does, waiting at most
 * timeout_ms milliseconds.
 *
 * Returns what thinkthen_general_next returns, or THINKTHEN_PENDING when the wait ends with
 * nothing to give. The call is unchanged, so read again, cancel or free it. A timeout_ms of 0
 * looks once and returns; the largest, UINT32_MAX, waits about 49.7 days, never without
 * limit. Use it in a language that must look for an interrupt between short waits, such as
 * one whose foreign calls cannot be cancelled from another thread. A language that can cancel
 * from another thread uses thinkthen_general_next; a cancel from another thread ends either
 * wait at once.
 * Pointers and threads:
 * One thread at a time drives call; thinkthen_general_cancel may run on any thread. result is
 * a writable buffer and error is NULL or a writable buffer; both are overwritten, not freed,
 * so free each after its last use with thinkthen_buffer_free.
 */
THINKTHEN_API THINKTHEN_NODISCARD
int32_t thinkthen_general_next_within(struct thinkthen_general *call,
                                      uint32_t timeout_ms,
                                      struct thinkthen_buffer *result,
                                      struct thinkthen_buffer *error);

/**
 * Read how many of a general call's input records are settled.
 *
 * The count is how many records, from the first, are decided and have no result still to be
 * returned: each one's row was returned by a read already, or it will have none, as a record
 * a filter declined. A row the call holds ready but has not returned keeps the count below
 * its position. Call it straight after thinkthen_general_next or
 * thinkthen_general_next_within, whatever that returned; a layer that holds a copy of each
 * record it sent then frees every one at a position at or below the count. The count is for
 * an "ask"; another operation, or NULL, gives 0. A rank gives its rows best first, not in
 * input order, so its count stays 0. A filter asked with "kept_only" holds its
 * failed rows for the error, so its count stops below the first failed record.
 * Pointers and threads:
 * The thread that drives call reads this; thinkthen_general_cancel may run on any thread.
 */
THINKTHEN_API uint64_t thinkthen_general_settled(const struct thinkthen_general *call);

/**
 * Ask a general call to stop.
 *
 * It returns at once. The next read returns -THINKTHEN_CODE_LOCAL_CANCELLED. A backend request
 * already sent may still be paid for. NULL is ignored.
 * Pointers and threads:
 * Any thread may call this, also while another thread drives call. call is live until every
 * such call returns.
 */
THINKTHEN_API void thinkthen_general_cancel(const struct thinkthen_general *call);

/**
 * Cancel and free a general call.
 *
 * NULL is ignored. It cancels the call and returns at once; it never waits for the call's
 * thread. A cancelled run stops at its next check, but a connection being opened can take up
 * to the attempt timeout, and an audit runs to its end. That thread owns everything it uses,
 * and it counts in its client's active_calls until its work has stopped, which can be a moment
 * after its last row or error; a settled usage waits for that, as thinkthen_client_free does.
 * Results already read stay valid.
 * Pointers and threads:
 * Call this once, after every other use of call, including thinkthen_general_cancel, has
 * returned.
 */
THINKTHEN_API void thinkthen_general_free(struct thinkthen_general *call);

/**
 * Fill error with the standard error a layer raises itself, worded by the library.
 *
 * request is {"code": "usage.closed", "language": "go"}, with an optional "function" such as
 * "tag" for usage.record-kind. The codes are usage.closed for a closed client, usage.settings,
 * usage.question and record.invalid for a value the layer cannot turn into JSON,
 * local.cancelled for a call the layer stopped itself, and usage.record-kind for a collection
 * given where one record belongs. For a case the library also refuses, such as a form entry
 * of another function, the request adds a "site" that describe lists under "layer_sites", and
 * the entry's "name" for a form site: {"code": "usage.function", "language": "go", "site":
 * "form_function", "name": "topic"}. The library then gives its own code and words. Returns the
 * negative of the error's code with its JSON in *error: -THINKTHEN_CODE_USAGE_ARGUMENT for a
 * request that is not valid, such as an unknown site or a code that is not the site's, or
 * -THINKTHEN_CODE_USAGE_ABI when the text is not UTF-8.
 * Pointers and threads:
 * Any thread may call this. request points to len readable bytes, or to a NUL-terminated
 * string when len is THINKTHEN_NUL_TERMINATED. error is NULL or a writable buffer; it is
 * overwritten, not freed.
 */
THINKTHEN_API THINKTHEN_NODISCARD
int32_t thinkthen_general_error(const char *request,
                                size_t len,
                                struct thinkthen_buffer *error);

/**
 * Give the text form of a result row from its JSON, as a general call returned it.
 *
 * The text is the one thinkthen_row_string gives for the same row: the answer, "unsure", or
 * "failed: " and the error's code and message, with a NUL character written as \0. A row read
 * in any offset unit prints the same text. One entry of an annotate row's answer, given as
 * its own JSON, prints the same way. Returns THINKTHEN_OK with the text in *out, or a
 * negative code with *out empty and the error's JSON in *error:
 * -THINKTHEN_CODE_USAGE_ARGUMENT for text that is not a row's or an entry's JSON, or
 * -THINKTHEN_CODE_USAGE_ABI when the text is not UTF-8 or out is NULL.
 * Pointers and threads:
 * Any thread may call this. row points to len readable bytes, or to a NUL-terminated string
 * when len is THINKTHEN_NUL_TERMINATED. out is a writable buffer and error is NULL or a
 * writable buffer; both are overwritten, not freed, so free each after its last use with
 * thinkthen_buffer_free.
 */
THINKTHEN_API THINKTHEN_NODISCARD
int32_t thinkthen_general_row_string(const char *row,
                                     size_t len,
                                     struct thinkthen_buffer *out,
                                     struct thinkthen_buffer *error);

/**
 * Write the original input of a many-record row to *out.
 *
 * *out borrows from the row and lasts until thinkthen_row_free(row), even after the call and
 * client are freed; never free it. Returns THINKTHEN_OK with *out written, or a negative code
 * with *out unchanged: -THINKTHEN_CODE_USAGE_ABI when the row has no retained input or
 * did not come from this library.
 * Pointers and threads:
 * Any thread may call this while no thread changes or frees row. out is writable. error is
 * NULL or initialized with THINKTHEN_ERROR_INIT. On a negative return it holds the code and
 * message; passing it again frees what it held, so a reused error leaks nothing. Free it with
 * thinkthen_error_free after its last use.
 */
THINKTHEN_API THINKTHEN_NODISCARD
int32_t thinkthen_row_original(const struct thinkthen_row *row,
                               struct thinkthen_record_view *out,
                               struct thinkthen_error *error);

/**
 * Answer one question about one record and write its whole row to *out.
 *
 * Returns THINKTHEN_OK with an answered or unsure row. A failed parent returns its
 * negative code with the output empty; answered forms keep failed entries. Read an
 * unsure row with thinkthen_row_answer_* to get THINKTHEN_UNSURE. Filter and rank
 * require a many-record call and are refused with usage.function.
 * Pointers and threads:
 * Any thread may call this, and threads may share the client and the question while no
 * thread changes the question. data points to len readable bytes (or a NUL-terminated
 * string with THINKTHEN_NUL_TERMINATED). out is initialized with THINKTHEN_ROW_INIT or
 * freed after its last use; error is NULL or initialized with THINKTHEN_ERROR_INIT. On a
 * negative return it holds the code and message; passing it again frees what it held, so a
 * reused error leaks nothing. Free it with thinkthen_error_free after its last use.
 */
THINKTHEN_API THINKTHEN_NODISCARD
int32_t thinkthen_run_one(const struct thinkthen_client *client,
                          const struct thinkthen_question *question,
                          const char *data,
                          size_t len,
                          thinkthen_record_kind kind,
                          struct thinkthen_row *out,
                          struct thinkthen_error *error);

/**
 * Validate annotation names against a table host's fixed columns and per-question suffixes.
 * No request is sent. Returns THINKTHEN_OK, or a negative shared error code naming a clash.
 * Pointers and threads:
 * question is live and not concurrently changed. Each array points to count readable
 * thinkthen_text values, or is NULL when count is zero. Their bytes remain readable until
 * return. error is NULL or initialized with THINKTHEN_ERROR_INIT and exclusively writable.
 */
THINKTHEN_API THINKTHEN_NODISCARD
int32_t thinkthen_question_validate_table_columns(const struct thinkthen_question *question,
                                                  const struct thinkthen_text *columns,
                                                  size_t column_count,
                                                  const struct thinkthen_text *suffixes,
                                                  size_t suffix_count,
                                                  struct thinkthen_error *error);

/**
 * Copy client usage into a sized typed output, with no allocation or waiting.
 * Pointers and threads:
 * client is live and cannot be freed concurrently. out is writable, initialized
 * with struct_size = sizeof(thinkthen_usage). error is NULL or initialized.
 */
THINKTHEN_API THINKTHEN_NODISCARD
int32_t thinkthen_client_usage_values(const struct thinkthen_client *client,
                                      struct thinkthen_usage *out,
                                      struct thinkthen_error *error);

/**
 * Write the complete row as saved JSON, with character offsets and no original record.
 * Works for answered, unsure and failed rows and form entries. The independent buffer is yours.
 * Pointers and threads:
 * row is live; out is writable and empty; error is NULL or initialized. Free out with
 * thinkthen_buffer_free before filling it again.
 */
THINKTHEN_API THINKTHEN_NODISCARD
int32_t thinkthen_row_to_json(const struct thinkthen_row *row,
                              struct thinkthen_buffer *out,
                              struct thinkthen_error *error);

#ifdef __cplusplus
}  // extern "C"
#endif  // __cplusplus


/*
 * THINKTHEN_ERROR_INIT and THINKTHEN_ROW_INIT initialize an empty error or row:
 * thinkthen_error error = THINKTHEN_ERROR_INIT; thinkthen_row row = THINKTHEN_ROW_INIT;
 * They set struct_size, which every function checks before it writes the slot.
 */
#ifdef __cplusplus
#define THINKTHEN_ERROR_INIT {sizeof(thinkthen_error), {}, {}, {}}
#define THINKTHEN_ROW_INIT {sizeof(thinkthen_row), {}, {}, {}, {}, {}, {}}
#else
#define THINKTHEN_ERROR_INIT {.struct_size = sizeof(thinkthen_error)}
#define THINKTHEN_ROW_INIT {.struct_size = sizeof(thinkthen_row)}
#endif
#define THINKTHEN_TEXT_RECORD(text) {sizeof(thinkthen_record_input), THINKTHEN_RECORD_TEXT, (text), THINKTHEN_NUL_TERMINATED}
#define THINKTHEN_JSON_RECORD(text) {sizeof(thinkthen_record_input), THINKTHEN_RECORD_JSON, (text), THINKTHEN_NUL_TERMINATED}
#endif  /* THINKTHEN_H */
