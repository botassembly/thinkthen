#include "internal.h"
#include <string.h>

/* thinkthen_call(request): one row for each result of a general request, as JSON. */
typedef struct {
    sqlite3_vtab base;
    sqlite3 *db;
    Connection *connection;
} CallTable;

typedef struct {
    sqlite3_vtab_cursor base;
    thinkthen_sql_call *call;
    thinkthen_buffer result;
    sqlite3_value *request;
    sqlite3_int64 rowid;
    int eof;
} CallCursor;

static int call_connect(sqlite3 *db, void *aux, int argc, const char *const *argv,
                        sqlite3_vtab **output, char **error) {
    (void)argc; (void)argv; (void)error;
    int result = sqlite3_vtab_config(db, SQLITE_VTAB_DIRECTONLY);
    if (result == SQLITE_OK) result = sqlite3_declare_vtab(db, "CREATE TABLE x(result TEXT, request HIDDEN)");
    if (result != SQLITE_OK) return result;
    CallTable *table = sqlite3_malloc64(sizeof(*table));
    if (table == NULL) return SQLITE_NOMEM;
    memset(table, 0, sizeof(*table));
    table->db = db;
    table->connection = aux;
    *output = &table->base;
    return SQLITE_OK;
}

static int call_best_index(sqlite3_vtab *base, sqlite3_index_info *index) {
    CallTable *table = (CallTable *)base;
    if (table->connection->source_depth > 0) {
        base->zErrMsg = sqlite3_mprintf("usage.not-allowed: nested thinkthen_* calls inside source_sql are not allowed");
        return SQLITE_ERROR;
    }
    int found = -1;
    for (int i = 0; i < index->nConstraint; i++) {
        if (index->aConstraint[i].iColumn != 1) continue;
        if (!index->aConstraint[i].usable) return SQLITE_CONSTRAINT;
        if (index->aConstraint[i].op != SQLITE_INDEX_CONSTRAINT_EQ || found != -1) {
            base->zErrMsg = sqlite3_mprintf("usage.argument: request takes one value, as request = ...");
            return SQLITE_ERROR;
        }
        found = i;
    }
    if (found < 0) {
        base->zErrMsg = sqlite3_mprintf("usage.argument: request is required for thinkthen_call");
        return SQLITE_ERROR;
    }
    index->aConstraintUsage[found].argvIndex = 1;
    index->aConstraintUsage[found].omit = 1;
    index->estimatedCost = 1000000;
    index->estimatedRows = 1;
    return SQLITE_OK;
}

static int call_disconnect(sqlite3_vtab *table) {
    sqlite3_free(table);
    return SQLITE_OK;
}

static int call_open(sqlite3_vtab *table, sqlite3_vtab_cursor **output) {
    CallCursor *cursor = sqlite3_malloc64(sizeof(*cursor));
    if (cursor == NULL) return SQLITE_NOMEM;
    memset(cursor, 0, sizeof(*cursor));
    cursor->base.pVtab = table;
    cursor->eof = 1;
    *output = &cursor->base;
    return SQLITE_OK;
}

static void call_reset(CallCursor *cursor) {
    thinkthen_sql_call_free(cursor->call);
    cursor->call = NULL;
    thinkthen_buffer_free(&cursor->result);
    sqlite3_value_free(cursor->request);
    cursor->request = NULL;
    cursor->eof = 1;
}

static int call_close(sqlite3_vtab_cursor *base) {
    call_reset((CallCursor *)base);
    sqlite3_free(base);
    return SQLITE_OK;
}

/* Ends the statement with message, which this takes; NULL means out of memory. */
static int call_failed(CallCursor *cursor, int code, char *message) {
    call_reset(cursor);
    sqlite3_free(cursor->base.pVtab->zErrMsg);
    cursor->base.pVtab->zErrMsg = message;
    return message == NULL ? SQLITE_NOMEM : code;
}

static int call_next(sqlite3_vtab_cursor *base) {
    CallCursor *cursor = (CallCursor *)base;
    sqlite3 *db = ((CallTable *)base->pVtab)->db;
    thinkthen_buffer_free(&cursor->result);
    for (;;) {
        thinkthen_error error = THINKTHEN_ERROR_INIT;
        int result = thinkthen_sql_call_poll_json(cursor->call, 10, sqlite_interrupted, db, &cursor->result, &error);
        if (sqlite3_is_interrupted(db)) {
            thinkthen_error_free(&error);
            return call_failed(cursor, SQLITE_INTERRUPT, sqlite3_mprintf("interrupted"));
        }
        if (result == THINKTHEN_PENDING) continue;
        /* A database gives a general request no records beyond those it holds. */
        if (result == THINKTHEN_NEEDS_INPUT) { thinkthen_sql_call_end_input(cursor->call); continue; }
        if (result < 0) {
            char *message = NULL;
            int code = engine_error(&error, &message);
            return call_failed(cursor, code, message);
        }
        cursor->eof = result == THINKTHEN_END;
        if (!cursor->eof) ++cursor->rowid;
        return SQLITE_OK;
    }
}

static int call_filter(sqlite3_vtab_cursor *base, int mask, const char *plan, int argc, sqlite3_value **argv) {
    (void)mask; (void)plan; (void)argc;
    CallCursor *cursor = (CallCursor *)base;
    Connection *connection = ((CallTable *)base->pVtab)->connection;
    if (connection->source_depth > 0)
        return call_failed(cursor, SQLITE_ERROR,
            sqlite3_mprintf("usage.not-allowed: nested thinkthen_* calls inside source_sql are not allowed"));
    call_reset(cursor);
    cursor->rowid = 0;
    cursor->request = sqlite3_value_dup(argv[0]);
    if (cursor->request == NULL) return SQLITE_NOMEM;
    char *message = NULL;
    int result = connection_default(connection, &message);
    if (result != SQLITE_OK) return call_failed(cursor, result, message);
    const char *text = (const char *)sqlite3_value_text(argv[0]);
    thinkthen_error error = THINKTHEN_ERROR_INIT;
    if (thinkthen_sql_call_open_json(connection->client, text ? text : "", (size_t)sqlite3_value_bytes(argv[0]),
                                     &cursor->call, &error) != THINKTHEN_OK) {
        result = engine_error(&error, &message);
        return call_failed(cursor, result, message);
    }
    return call_next(base);
}

static int call_eof(sqlite3_vtab_cursor *base) { return ((CallCursor *)base)->eof; }

static int call_column(sqlite3_vtab_cursor *base, sqlite3_context *context, int column) {
    CallCursor *cursor = (CallCursor *)base;
    if (column == 1) { sqlite3_result_value(context, cursor->request); return SQLITE_OK; }
    sqlite3_result_text64(context, (const char *)cursor->result.data, cursor->result.len, SQLITE_TRANSIENT, SQLITE_UTF8);
    sqlite3_result_subtype(context, JSON_SUBTYPE);
    return SQLITE_OK;
}

static int call_rowid(sqlite3_vtab_cursor *base, sqlite3_int64 *id) {
    *id = ((CallCursor *)base)->rowid;
    return SQLITE_OK;
}

static const sqlite3_module call_module = {.iVersion = 1, .xConnect = call_connect, .xBestIndex = call_best_index,
    .xDisconnect = call_disconnect, .xOpen = call_open, .xClose = call_close, .xFilter = call_filter,
    .xNext = call_next, .xEof = call_eof, .xColumn = call_column, .xRowid = call_rowid};

int call_register(sqlite3 *db, Connection *connection) {
    ++connection->references;
    return sqlite3_create_module_v2(db, "thinkthen_call", &call_module, connection, connection_release);
}
