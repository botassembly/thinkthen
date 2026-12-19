#ifndef THINKTHEN_SQLITE_INTERNAL_H
#define THINKTHEN_SQLITE_INTERNAL_H

#include <sqlite3ext.h>
SQLITE_EXTENSION_INIT3
#include <thinkthen_sql.h>

/* One setting the connection was given, by name, so each change passes them all. */
typedef struct {
    char *name;
    sqlite3_value *value;
} Setting;

typedef struct {
    unsigned references;
    unsigned generation;
    int source_depth;
    thinkthen_client *client;
    thinkthen_buffer settings;
    Setting *given;
    int given_count;
} Connection;

typedef struct {
    Connection *connection;
    const char *function;
    thinkthen_function id;
    int is_run;
} Registration;

enum { ARG_SOURCE, ARG_ROUTINE, ARG_QUESTION, ARG_CHOICES, ARG_CHOICES_FIELD, ARG_NONE_OF_THE_ABOVE,
    ARG_LABELS, ARG_LEVELS, ARG_KINDS, ARG_RULES, ARG_QUESTIONS, ARG_THRESHOLD, ARG_LOW, ARG_HIGH,
    ARG_TOP, ARG_FIELD, ARG_PARAMS, ARG_RECORD, ARG_ID, ARG_CHOICES_COLUMN, ARG_FORMAT, ARG_NAME,
    ARG_YES_MEANS, ARG_NO_MEANS, ARG_DESCRIPTIONS, ARG_DISTINCT, ARG_MAX_ASKS, ARG_RAISE, ARG_COUNT };
extern const char *const argument_names[ARG_COUNT];
/* The shared SQL row shape, in the order DuckDB and PostgreSQL also use. */
enum { COL_POSITION, COL_ID, COL_RECORD, COL_ANSWER, COL_PROBABILITY, COL_STATUS, COL_CODE, COL_MESSAGE,
    COL_HTTP, COL_SOURCE, COL_DETAIL, COL_COUNT };
enum { COL_RULE = COL_COUNT, COL_ANSWER_JSON = COL_COUNT + 1 };
extern const char *const tt_columns[COL_COUNT];

typedef struct {
    sqlite3_vtab base;
    sqlite3 *db;
    Registration *registration;
    int arguments[ARG_COUNT], argument_count;
} Table;

typedef struct {
    sqlite3_vtab_cursor base;
    sqlite3_stmt *source;
    /* The cursor's disk-backed spool: its inputs, and each row's finished cells. */
    sqlite3 *replay;
    sqlite3_stmt *save, *read, *shown;
    sqlite3_stmt *pack_json;
    int complete, mask;
    sqlite3_int64 changes, data_version;
    unsigned generation;
    thinkthen_sql_call *call;
    sqlite3_value *arguments[ARG_COUNT];
    sqlite3_stmt *input_save;
    sqlite3_int64 input_count;
    int record_column, id_column, choices_column, json;
    sqlite3_int64 rowid;
    int eof;
} Cursor;

/* JSON1 marks JSON text with this subtype, so json_object nests it unquoted. */
enum { JSON_SUBTYPE = 74 };

thinkthen_sql_cell sql_cell(sqlite3_value *value);
uint8_t sqlite_interrupted(void *context);
int replay_open(Cursor *cursor);
int replay_save(Cursor *cursor, const thinkthen_row *row);
int replay_next(Cursor *cursor);
int replay_same(Cursor *cursor,int mask,sqlite3_value **argv);
int replay_save_input(Cursor *cursor,sqlite3_value *id,sqlite3_value *record);

void connection_release(void *pointer);
int connection_client(Connection *connection, thinkthen_buffer *settings, char **diagnostic);
int connection_default(Connection *connection, char **diagnostic);
int engine_error(thinkthen_error *error, char **diagnostic);
int usage_error(Cursor *cursor, const char *format, ...);
void cursor_clear(Cursor *cursor);
int cursor_error(Cursor *cursor, int code, const char *message);
int call_argument(int argument);
int question_open(Cursor *cursor);
int source_open(Cursor *cursor);
int source_chunk(Cursor *cursor);
int cursor_advance(Cursor *cursor);
int cursor_column(sqlite3_vtab_cursor *base, sqlite3_context *context, int column);
int call_register(sqlite3 *db, Connection *connection);

#endif
