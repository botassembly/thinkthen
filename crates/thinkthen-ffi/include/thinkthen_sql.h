/* Generated database declarations. Do not edit. */

#ifndef THINKTHEN_SQL_H
#define THINKTHEN_SQL_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include <stdlib.h>
#include "thinkthen.h"

/**
 * SQL NULL.
 */
#define THINKTHEN_SQL_NULL 0

/**
 * Text.
 */
#define THINKTHEN_SQL_TEXT 1

/**
 * A signed 64-bit integer.
 */
#define THINKTHEN_SQL_INTEGER 2

/**
 * A double.
 */
#define THINKTHEN_SQL_REAL 3

/**
 * A boolean.
 */
#define THINKTHEN_SQL_BOOLEAN 4

/**
 * JSON text for a list or an object, to store in the database's own JSON type.
 */
#define THINKTHEN_SQL_JSON 5

/**
 * The row's position, counted from 1.
 */
#define THINKTHEN_SQL_COLUMN_POSITION 0

/**
 * The record's id in its own type: text, an integer, or NULL.
 */
#define THINKTHEN_SQL_COLUMN_ID 1

/**
 * The answer: a scalar, or JSON for a list, a span or annotate's bare answers.
 */
#define THINKTHEN_SQL_COLUMN_ANSWER 2

/**
 * The probability, or NULL.
 */
#define THINKTHEN_SQL_COLUMN_PROBABILITY 3

/**
 * answered, unsure or failed.
 */
#define THINKTHEN_SQL_COLUMN_STATUS 4

/**
 * A failed row's error code.
 */
#define THINKTHEN_SQL_COLUMN_ERROR_CODE 5

/**
 * A failed row's error message.
 */
#define THINKTHEN_SQL_COLUMN_ERROR_MESSAGE 6

/**
 * A failed row's HTTP status, when the backend gave one.
 */
#define THINKTHEN_SQL_COLUMN_ERROR_HTTP_STATUS 7

/**
 * The question identity, name, backend and model, as JSON.
 */
#define THINKTHEN_SQL_COLUMN_SOURCE 8

/**
 * The detail as JSON; annotate's holds each question's full outcome.
 */
#define THINKTHEN_SQL_COLUMN_DETAIL 9

/**
 * The record's id as JSON, for a database whose id column has one type.
 */
#define THINKTHEN_SQL_COLUMN_ID_JSON 10

/**
 * Optional fitted side-rule execution metadata, as JSON.
 */
#define THINKTHEN_SQL_COLUMN_RULE 11

/**
 * A database extension's call for one statement; free it with thinkthen_sql_call_free.
 */
typedef struct thinkthen_sql_call thinkthen_sql_call;

/**
 * An admitted Tier 1 routine snapshot for a database extension; free it with
 * thinkthen_sql_routine_free.
 */
typedef struct thinkthen_sql_routine thinkthen_sql_routine;

/**
 * A database's interrupt check: returns nonzero to stop the call. It must not throw,
 * unwind, long-jump or call back into this library.
 */
typedef uint8_t (*thinkthen_interrupt_probe)(void*);

/**
 * One database row's input for thinkthen_sql_call_send_chunk; copied before return.
 */
typedef struct thinkthen_sql_input {
  /**
   * How to read data, a thinkthen_record_kind; missing and invalid rows need no data.
   */
  uint32_t kind;
  /**
   * The row's bytes; NULL only when len is 0.
   */
  const char *data;
  /**
   * The byte length; not NUL-terminated.
   */
  size_t len;
} thinkthen_sql_input;

/**
 * One finished SQL value from thinkthen_sql_row_cell, or one SQL argument's value for
 * thinkthen_sql_question_from_arguments. kind is a THINKTHEN_SQL_* value kind and says which
 * member holds the value; a list or an object is JSON text in text.
 */
typedef struct thinkthen_sql_cell {
  /**
   * THINKTHEN_SQL_NULL, _TEXT, _INTEGER, _REAL, _BOOLEAN or _JSON.
   */
  uint32_t kind;
  /**
   * The value of a _BOOLEAN cell, 0 or 1.
   */
  uint8_t boolean;
  /**
   * The value of an _INTEGER cell.
   */
  int64_t integer;
  /**
   * The value of a _REAL cell.
   */
  double real;
  /**
   * The UTF-8 bytes of a _TEXT or _JSON cell, not NUL-terminated.
   */
  thinkthen_text text;
} thinkthen_sql_cell;

/**
 * One SQL argument by name for thinkthen_sql_question_from_arguments.
 */
typedef struct thinkthen_sql_argument {
  /**
   * The argument's SQL name, such as question, choices or threshold.
   */
  thinkthen_text name;
  /**
   * Its value; THINKTHEN_SQL_NULL leaves it out.
   */
  struct thinkthen_sql_cell value;
} thinkthen_sql_argument;

#ifdef __cplusplus
extern "C" {
#endif // __cplusplus

/**
 * Open a client for a database extension from settings JSON and the administrator's allowed
 * backends and models.
 *
 * allowed lists the backend:model pairs the administrator allows, separated by commas; a model
 * of * allows every model of that backend. An empty list allows nothing, and NULL with
 * allowed_len 0 allows only the default backend and its default model.
 * Returns THINKTHEN_OK with *out set, or a negative
 * code with *out set to NULL: -THINKTHEN_CODE_USAGE_SQL_POLICY for a policy that is not valid,
 * -THINKTHEN_CODE_USAGE_SQL_SELECTION when it does not allow the chosen backend and model,
 * another usage code for settings that are not valid, or -THINKTHEN_CODE_USAGE_ABI when the
 * text is not UTF-8. The caller owns *out and frees it with thinkthen_client_free; an old
 * handle in *out is not freed. A general call on the client runs only operations that touch
 * no file and start no program, and asks only this backend; it refuses anything else with
 * -THINKTHEN_CODE_USAGE_NOT_ALLOWED.
 * Pointers and threads:
 * Any thread may call this. settings points to len readable bytes, or to a NUL-terminated
 * string when len is THINKTHEN_NUL_TERMINATED; it is copied before return. allowed points to
 * allowed_len readable bytes, or to a NUL-terminated string when allowed_len is
 * THINKTHEN_NUL_TERMINATED; it is copied before return. out is writable. error is NULL or
 * initialized with THINKTHEN_ERROR_INIT. On a negative return it holds the code and message;
 * passing it again frees what it held, so a reused error leaks nothing. Free it with
 * thinkthen_error_free after its last use.
 */
THINKTHEN_API THINKTHEN_NODISCARD
int32_t thinkthen_sql_client_open_with_policy(const char *settings,
                                              size_t len,
                                              const char *allowed,
                                              size_t allowed_len,
                                              thinkthen_client **out,
                                              thinkthen_error *error);

/**
 * Open a client for a database extension from settings JSON, with no administrator limit.
 *
 * Returns THINKTHEN_OK with *out set, or a negative code with *out set to NULL: a usage code
 * for settings that are not valid, or -THINKTHEN_CODE_USAGE_ABI when the text is not UTF-8.
 * The caller owns *out and frees it with thinkthen_client_free; an old handle in *out is not
 * freed. A general call on the client runs only operations that touch no file and start no
 * program, and asks only this backend; it refuses anything else with
 * -THINKTHEN_CODE_USAGE_NOT_ALLOWED.
 * Pointers and threads:
 * Any thread may call this. settings points to len readable bytes, or to a NUL-terminated
 * string when len is THINKTHEN_NUL_TERMINATED; it is copied before return. out is writable.
 * error is NULL or initialized with THINKTHEN_ERROR_INIT. On a negative return it holds the
 * code and message; passing it again frees what it held, so a reused error leaks nothing. Free
 * it with thinkthen_error_free after its last use.
 */
THINKTHEN_API THINKTHEN_NODISCARD
int32_t thinkthen_sql_client_open(const char *settings,
                                  size_t len,
                                  thinkthen_client **out,
                                  thinkthen_error *error);

/**
 * Open a database call that asks question about each chunk of rows.
 *
 * Returns THINKTHEN_OK with *out set, or a negative code with *out set to NULL:
 * -THINKTHEN_CODE_USAGE_QUESTION for an incomplete question, -THINKTHEN_CODE_USAGE_NAME for a
 * bad name, or -THINKTHEN_CODE_USAGE_ABI when the text is not UTF-8. The caller owns *out and
 * frees it with thinkthen_sql_call_free; an old handle in *out is not freed.
 * Pointers and threads:
 * Any thread may call this while no thread changes question. name is NULL or points to a
 * readable thinkthen_text. out is writable. error is NULL or initialized with
 * THINKTHEN_ERROR_INIT. On a negative return it holds the code and message; passing it again
 * frees what it held, so a reused error leaks nothing. Free it with thinkthen_error_free after
 * its last use.
 */
THINKTHEN_API THINKTHEN_NODISCARD
int32_t thinkthen_sql_call_open_question(const thinkthen_client *client,
                                         const thinkthen_question *question,
                                         const thinkthen_text *name,
                                         struct thinkthen_sql_call **out,
                                         thinkthen_error *error);

/**
 * Open a database call from request JSON, for a database's general table function.
 *
 * The request is what thinkthen_general_open takes, and the client's limits apply: a request
 * that reads or writes a file, starts a program, or asks another backend fails with
 * -THINKTHEN_CODE_USAGE_NOT_ALLOWED before it acts. Read its results with
 * thinkthen_sql_call_poll_json. A general table function asks a question with the "ask"
 * operation, as every language does. Rows, labels and saved runs the request brings back may
 * spell spans start_offset and end_offset, as those results say them in SQL. Returns
 * THINKTHEN_OK with *out set, or a negative code
 * with *out set to NULL: a usage code for a request that is not valid, or
 * -THINKTHEN_CODE_USAGE_ABI when the text is not UTF-8. Text positions count characters, as
 * SQL does. The caller owns *out and frees it with thinkthen_sql_call_free; an old handle in
 * *out is not freed.
 * Pointers and threads:
 * Any thread may call this. data points to len readable bytes, or to a NUL-terminated string
 * when len is THINKTHEN_NUL_TERMINATED; it is copied before return. out is writable. error is
 * NULL or initialized with THINKTHEN_ERROR_INIT. On a negative return it holds the code and
 * message; passing it again frees what it held, so a reused error leaks nothing. Free it with
 * thinkthen_error_free after its last use.
 */
THINKTHEN_API THINKTHEN_NODISCARD
int32_t thinkthen_sql_call_open_json(const thinkthen_client *client,
                                     const char *data,
                                     size_t len,
                                     struct thinkthen_sql_call **out,
                                     thinkthen_error *error);

/**
 * Wait for a general database call's next result, as JSON.
 *
 * Waits at most timeout_ms, calling interrupted(context) around the wait; when it returns
 * nonzero the call stops with -THINKTHEN_CODE_LOCAL_CANCELLED. Returns THINKTHEN_OK with one
 * result's JSON in *out, the general call's own with its spans saying start_offset and
 * end_offset; THINKTHEN_NEEDS_INPUT when the request waits for records, which a database
 * answers with thinkthen_sql_call_end_input; THINKTHEN_PENDING when the wait ends first;
 * THINKTHEN_END; or a negative code for the call as a whole. -THINKTHEN_CODE_USAGE_FUNCTION
 * means the call asks a question, from thinkthen_sql_call_open_question; its rows are read
 * with thinkthen_sql_call_poll.
 * Pointers and threads:
 * One database thread drives call. interrupted is NULL or a function that returns without
 * throwing, unwinding, long-jumping or calling back into this library. out is writable and
 * empty; free it with thinkthen_buffer_free before polling again. error is NULL or
 * initialized with THINKTHEN_ERROR_INIT. On a negative return it holds the code and message;
 * passing it again frees what it held, so a reused error leaks nothing. Free it with
 * thinkthen_error_free after its last use.
 */
THINKTHEN_API THINKTHEN_NODISCARD
int32_t thinkthen_sql_call_poll_json(struct thinkthen_sql_call *call,
                                     uint32_t timeout_ms,
                                     thinkthen_interrupt_probe interrupted,
                                     void *context,
                                     thinkthen_buffer *out,
                                     thinkthen_error *error);

/**
 * Refuse a zero byte in this call's JSON input and output text, as PostgreSQL must.
 *
 * With enabled 1, a JSON record holding a zero byte, and a row whose text or id would hold
 * one, fail as their own rows with record.json; so does a row a general request reads, and
 * any other general result holding one fails the call with record.json. enabled is 0 or 1;
 * set it before sending.
 * Pointers and threads:
 * One database thread drives call. error is NULL or an initialized, exclusive output.
 */
THINKTHEN_API THINKTHEN_NODISCARD
int32_t thinkthen_sql_call_refuse_zero_bytes(struct thinkthen_sql_call *call,
                                             uint8_t enabled,
                                             thinkthen_error *error);

/**
 * Select whether completion reports failed records; filter always reports them.
 * Rows remain available until the final statement failure. enabled is 0 or 1.
 * Pointers and threads:
 * One database thread drives call. error is NULL or an initialized, exclusive output.
 */
THINKTHEN_API THINKTHEN_NODISCARD
int32_t thinkthen_sql_call_set_raise_if_failed(struct thinkthen_sql_call *call,
                                               uint8_t enabled,
                                               thinkthen_error *error);

/**
 * Send count database rows to a call.
 *
 * Send only after thinkthen_sql_call_poll returns THINKTHEN_NEEDS_INPUT. Returns THINKTHEN_OK,
 * or -THINKTHEN_CODE_USAGE_ABI when the call is not waiting for input or a record is
 * malformed. A value that is not valid text fails as its own row.
 * Pointers and threads:
 * One database thread drives call. records points to count readable records whose bytes are
 * copied before return. error is NULL or initialized with THINKTHEN_ERROR_INIT. On a negative
 * return it holds the code and message; passing it again frees what it held, so a reused error
 * leaks nothing. Free it with thinkthen_error_free after its last use.
 */
THINKTHEN_API THINKTHEN_NODISCARD
int32_t thinkthen_sql_call_send_chunk(struct thinkthen_sql_call *call,
                                      const struct thinkthen_sql_input *records,
                                      size_t count,
                                      thinkthen_error *error);

/**
 * Send count database rows to a call, each with the id the query selected for it.
 *
 * As thinkthen_sql_call_send_chunk, and ids gives each record's id as JSON text: the row
 * that comes back for records[i] carries ids[i] as its id. ids is NULL, or ids[i].data is
 * NULL, to keep the id the record holds. An id that is not JSON is -THINKTHEN_CODE_USAGE_ABI,
 * and nothing is sent. With thinkthen_sql_call_refuse_zero_bytes set, an id holding a zero
 * byte, NaN or an infinity fails its row with record.json.
 * Pointers and threads:
 * One database thread drives call. records points to count readable records and ids is NULL
 * or points to count readable thinkthen_text values; their bytes are copied before return.
 * error is NULL or initialized with THINKTHEN_ERROR_INIT. On a negative return it holds the
 * code and message; passing it again frees what it held, so a reused error leaks nothing. Free
 * it with thinkthen_error_free after its last use.
 */
THINKTHEN_API THINKTHEN_NODISCARD
int32_t thinkthen_sql_call_send_with_ids(struct thinkthen_sql_call *call,
                                         const struct thinkthen_sql_input *records,
                                         const thinkthen_text *ids,
                                         size_t count,
                                         thinkthen_error *error);

/**
 * Say no more rows are coming, and send the last partial batch.
 *
 * It returns at once.
 * Pointers and threads:
 * One database thread drives call. call is live.
 */
THINKTHEN_API void thinkthen_sql_call_end_input(struct thinkthen_sql_call *call);

/**
 * Read how many of a database call's input records are settled.
 *
 * The count is how many records, from the first, are decided and have no row still to be
 * returned: each one's row was returned by thinkthen_sql_call_poll already, or it will have
 * none, as a record a filter declined. Call it straight after thinkthen_sql_call_poll or
 * thinkthen_sql_call_poll_json, whatever that returned; a database that holds a copy of each
 * record it sent then frees every one at a position at or below the count. A rank gives its
 * rows best first, not in input order, so its count stays 0. NULL gives 0.
 * Pointers and threads:
 * One database thread drives call. call is NULL or live.
 */
THINKTHEN_API uint64_t thinkthen_sql_call_settled(const struct thinkthen_sql_call *call);

/**
 * Wait for the next row, request for input, or end, on the database thread.
 *
 * Waits at most timeout_ms, calling interrupted(context) around the wait; when it returns
 * nonzero the call stops with -THINKTHEN_CODE_LOCAL_CANCELLED. Returns THINKTHEN_OK with the
 * next row in *out, THINKTHEN_NEEDS_INPUT, THINKTHEN_PENDING when the wait ends first,
 * THINKTHEN_END, or a negative code for the call as a whole. A failed record is THINKTHEN_OK
 * with a failed row. A filter gives only the rows it keeps: a record it declines, is unsure
 * of or fails gives no row, and its failed records are named by the error the call ends in.
 * Read the row's columns with thinkthen_sql_row_cell. *out is overwritten,
 * not freed, so free it with thinkthen_row_free before polling again.
 * -THINKTHEN_CODE_USAGE_FUNCTION means the call runs a general request; read it with
 * thinkthen_sql_call_poll_json.
 * Pointers and threads:
 * One database thread drives call. interrupted is NULL or a function that returns without
 * throwing, unwinding, long-jumping or calling back into this library. out is initialized with
 * THINKTHEN_ROW_INIT. error is NULL or initialized with THINKTHEN_ERROR_INIT. On a negative
 * return it holds the code and message; passing it again frees what it held, so a reused error
 * leaks nothing. Free it with thinkthen_error_free after its last use.
 */
THINKTHEN_API THINKTHEN_NODISCARD
int32_t thinkthen_sql_call_poll(struct thinkthen_sql_call *call,
                                uint32_t timeout_ms,
                                thinkthen_interrupt_probe interrupted,
                                void *context,
                                thinkthen_row *out,
                                thinkthen_error *error);

/**
 * Read one finished column of a database row.
 *
 * column is a THINKTHEN_SQL_COLUMN_* value. Writes *out: its kind says which member holds the
 * value, and a list or an object is JSON text, its spans saying start_offset and end_offset,
 * for the database to store in its own JSON type. Text borrows from the row until it is freed.
 * Returns THINKTHEN_OK, or -THINKTHEN_CODE_USAGE_ABI for an unknown column or a row this
 * library did not write.
 * Pointers and threads:
 * row is live and initialized, with no concurrent mutation. out is writable. error is NULL or
 * initialized with THINKTHEN_ERROR_INIT. On a negative return it holds the code and message;
 * passing it again frees what it held, so a reused error leaks nothing. Free it with
 * thinkthen_error_free after its last use.
 */
THINKTHEN_API THINKTHEN_NODISCARD
int32_t thinkthen_sql_row_cell(const thinkthen_row *row,
                               uint32_t column,
                               struct thinkthen_sql_cell *out,
                               thinkthen_error *error);

/**
 * Build the question a database function's SQL arguments ask.
 *
 * function is a thinkthen_function. Each argument is a name and a value; a NULL value leaves
 * the argument out. The names are the SQL argument names: question, choices, labels, levels,
 * kinds, rules, questions, threshold, low, high, field, top, yes_means, no_means and
 * descriptions. A list or an object comes as JSON, or as text that holds JSON. Returns
 * THINKTHEN_OK with *out set to a new question, or a negative code with *out set to NULL:
 * -THINKTHEN_CODE_USAGE_ARGUMENT for an unknown name or a value of the wrong kind, another usage
 * code for a question that is not valid, or -THINKTHEN_CODE_USAGE_ABI when text is not UTF-8.
 * The caller owns *out and frees it with thinkthen_question_free; an old handle in *out is not
 * freed.
 * Pointers and threads:
 * Any thread may call this. arguments points to count readable arguments whose text is copied
 * before return. out is writable. error is NULL or initialized with THINKTHEN_ERROR_INIT. On a
 * negative return it holds the code and message; passing it again frees what it held, so a
 * reused error leaks nothing. Free it with thinkthen_error_free after its last use.
 */
THINKTHEN_API THINKTHEN_NODISCARD
int32_t thinkthen_sql_question_from_arguments(thinkthen_function function,
                                              const struct thinkthen_sql_argument *arguments,
                                              size_t count,
                                              thinkthen_question **out,
                                              thinkthen_error *error);

/**
 * Build a database client's settings from the database's own settings, by name.
 *
 * Each argument is a setting's name and its value; a NULL value leaves the setting out. The
 * names are backend and model, which are text, and batch, max_retries, initial_backoff_ms and
 * attempt_timeout_ms, which are integers. Returns THINKTHEN_OK with the settings as JSON in
 * *out, for thinkthen_sql_client_open or thinkthen_sql_client_open_with_policy; the same
 * settings give the same text in any order, so a database can compare it to tell when to open
 * a new client. Returns -THINKTHEN_CODE_USAGE_SETTINGS with *out empty for url, api_key,
 * key_source or max_requests, which a database's caller may not choose, even with a NULL
 * value; for a name that is not a setting; and for a value of the wrong kind; or
 * -THINKTHEN_CODE_USAGE_ABI when text is not UTF-8.
 * Pointers and threads:
 * Any thread may call this. arguments points to count readable arguments whose text is copied
 * before return. out is writable and empty; free it with thinkthen_buffer_free. error is NULL
 * or initialized with THINKTHEN_ERROR_INIT. On a negative return it holds the code and
 * message; passing it again frees what it held, so a reused error leaks nothing. Free it with
 * thinkthen_error_free after its last use.
 */
THINKTHEN_API THINKTHEN_NODISCARD
int32_t thinkthen_sql_settings_from_arguments(const struct thinkthen_sql_argument *arguments,
                                              size_t count,
                                              thinkthen_buffer *out,
                                              thinkthen_error *error);

/**
 * Cancel and free a database call.
 *
 * Free a database call. NULL is ignored. It does not wait for a backend request in flight.
 * Pointers and threads:
 * Call this once, after every other use of call has returned.
 */
THINKTHEN_API void thinkthen_sql_call_free(struct thinkthen_sql_call *call);

/**
 * Load, lock-verify and snapshot one Tier 1 routine from the operator-only SQL routines
 * directory.
 *
 * When routines_dir is NULL and dir_len is 0, reads THINKTHEN_SQL_ROUTINES from the process
 * environment; otherwise uses routines_dir (for example PostgreSQL's superuser-only
 * thinkthen.routines_dir). Enforces absolute paths, directory ownership, non-world-writable
 * permissions, mandatory thinkthen.lock.json, read-once O_NOFOLLOW loading, canonical
 * containment, SHA-256 verification and Tier 1 admission. The caller owns *out and frees it
 * with thinkthen_sql_routine_free.
 * Pointers and threads:
 * Any thread may call this. routines_dir is NULL with dir_len 0 or points to dir_len readable
 * UTF-8 bytes (or NUL-terminated when THINKTHEN_NUL_TERMINATED). routine_id points to id_len
 * readable UTF-8 bytes. out is writable. error is NULL or initialized with THINKTHEN_ERROR_INIT.
 */
THINKTHEN_API THINKTHEN_NODISCARD
int32_t thinkthen_sql_routine_open(const char *routines_dir,
                                   size_t dir_len,
                                   const char *routine_id,
                                   size_t id_len,
                                   struct thinkthen_sql_routine **out,
                                   thinkthen_error *error);

/**
 * Describe an admitted routine snapshot as JSON for typed SQL bind-time schema construction.
 *
 * Writes a JSON object with id, routine_hash, answer_type, row_cardinality, scalar_text and
 * optional step_functions into *out. Free *out with thinkthen_buffer_free.
 * Pointers and threads:
 * Any thread may call this while routine is live. out is writable and empty. error is NULL or
 * initialized with THINKTHEN_ERROR_INIT.
 */
THINKTHEN_API THINKTHEN_NODISCARD
int32_t thinkthen_sql_routine_describe(const struct thinkthen_sql_routine *routine,
                                       thinkthen_buffer *out,
                                       thinkthen_error *error);

/**
 * Open a database call that executes an admitted Tier 1 routine snapshot over streamed rows.
 *
 * Uses the client's current authorized backend/model and a fresh per-call request allowance
 * from THINKTHEN_SQL_MAX_REQUESTS. distinct is NULL or a SQL cell holding NULL, a boolean,
 * "window", "exact" or a positive integer window size. max_asks_per_record is 0 to use the
 * routine's governed cap or a positive integer not exceeding it. The caller owns *out and
 * frees it with thinkthen_sql_call_free.
 * Pointers and threads:
 * Any thread may call this while client and routine are live. distinct is NULL or points to a
 * readable thinkthen_sql_cell. out is writable. error is NULL or initialized with
 * THINKTHEN_ERROR_INIT.
 */
THINKTHEN_API THINKTHEN_NODISCARD
int32_t thinkthen_sql_call_open_routine(const thinkthen_client *client,
                                        const struct thinkthen_sql_routine *routine,
                                        const struct thinkthen_sql_cell *distinct,
                                        int64_t max_asks_per_record,
                                        struct thinkthen_sql_call **out,
                                        thinkthen_error *error);

/**
 * Free an admitted SQL routine snapshot. NULL is ignored.
 * Pointers and threads:
 * Call this once, after every other use of routine has returned.
 */
THINKTHEN_API void thinkthen_sql_routine_free(struct thinkthen_sql_routine *routine);

#ifdef __cplusplus
}  // extern "C"
#endif  // __cplusplus

#endif  /* THINKTHEN_SQL_H */
