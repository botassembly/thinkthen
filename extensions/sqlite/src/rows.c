#include "internal.h"
#include <string.h>
#include <stdarg.h>

int engine_error(thinkthen_error *error, char **diagnostic) {
    int result = error->code == THINKTHEN_CODE_LOCAL_CANCELLED ? SQLITE_INTERRUPT : SQLITE_ERROR;
    const char *code = thinkthen_code_name(error->code);
    *diagnostic = code == NULL
        ? sqlite3_mprintf("%s: %s", THINKTHEN_ABI_ERROR_CODE, THINKTHEN_ABI_ERROR_MESSAGE)
        : sqlite3_mprintf("%s: %.*s", code, (int)error->message.len, (const char *)error->message.data);
    thinkthen_error_free(error);
    return *diagnostic == NULL ? SQLITE_NOMEM : result;
}

/* A SQL value as the host reads it; a blob's bytes are text the host checks. */
thinkthen_sql_cell sql_cell(sqlite3_value *value) {
    thinkthen_sql_cell cell = { .kind = THINKTHEN_SQL_NULL };
    switch (value == NULL ? SQLITE_NULL : sqlite3_value_type(value)) {
    case SQLITE_INTEGER: cell.kind = THINKTHEN_SQL_INTEGER; cell.integer = sqlite3_value_int64(value); break;
    case SQLITE_FLOAT: cell.kind = THINKTHEN_SQL_REAL; cell.real = sqlite3_value_double(value); break;
    case SQLITE_TEXT: case SQLITE_BLOB:
        cell.kind = THINKTHEN_SQL_TEXT;
        cell.text.data = (const char *)sqlite3_value_text(value);
        cell.text.len = (size_t)sqlite3_value_bytes(value);
        break;
    }
    return cell;
}

void connection_release(void *pointer) {
    Connection *connection = pointer;
    if (--connection->references == 0) {
        thinkthen_client_free(connection->client);
        thinkthen_buffer_free(&connection->settings);
        for (int n = 0; n < connection->given_count; ++n) {
            sqlite3_free(connection->given[n].name);
            sqlite3_value_free(connection->given[n].value);
        }
        sqlite3_free(connection->given);
        sqlite3_free(connection);
    }
}

/* Open a client for settings the host built, unless they are the ones in use. Takes settings. */
int connection_client(Connection *connection, thinkthen_buffer *settings, char **diagnostic) {
    if (connection->client != NULL && connection->settings.len == settings->len &&
        memcmp(connection->settings.data, settings->data, settings->len) == 0) {
        thinkthen_buffer_free(settings);
        return SQLITE_OK;
    }
    thinkthen_client *client = NULL;
    thinkthen_error error = THINKTHEN_ERROR_INIT;
    int result = thinkthen_sql_client_open((const char *)settings->data, settings->len, &client, &error);
    if (result != THINKTHEN_OK) {
        thinkthen_buffer_free(settings);
        return engine_error(&error, diagnostic);
    }
    thinkthen_client_free(connection->client);
    thinkthen_buffer_free(&connection->settings);
    connection->client = client;
    connection->settings = *settings;
    *settings = (thinkthen_buffer){0};
    ++connection->generation;
    return SQLITE_OK;
}

void cursor_clear(Cursor *cursor) {
    thinkthen_sql_call_free(cursor->call);
    cursor->call = NULL;
    sqlite3_finalize(cursor->source);
    cursor->source = NULL;
    for (int i = 0; i < ARG_COUNT; ++i) {
        sqlite3_value_free(cursor->arguments[i]);
        cursor->arguments[i] = NULL;
    }
    sqlite3_finalize(cursor->read);cursor->read=NULL;
    sqlite3_finalize(cursor->save);cursor->save=NULL;
    sqlite3_finalize(cursor->input_save);cursor->input_save=NULL;
    sqlite3_finalize(cursor->pack_json);cursor->pack_json=NULL;
    cursor->shown=NULL;
    cursor->input_count=0;
    sqlite3_close(cursor->replay);cursor->replay=NULL;
    cursor->complete=0;
    cursor->eof = 1;
}

int cursor_error(Cursor *cursor, int code, const char *message) {
    char *copy = sqlite3_mprintf("%s", message);
    cursor_clear(cursor);
    sqlite3_free(cursor->base.pVtab->zErrMsg);
    cursor->base.pVtab->zErrMsg = copy;
    return copy == NULL ? SQLITE_NOMEM : code;
}

/* The extension's own argument mistakes carry the shared usage.argument code. */
int usage_error(Cursor *cursor, const char *format, ...) {
    va_list arguments;
    va_start(arguments, format);
    char *detail = sqlite3_vmprintf(format, arguments);
    va_end(arguments);
    char *message = detail == NULL ? NULL : sqlite3_mprintf("usage.argument: %s", detail);
    sqlite3_free(detail);
    if (message == NULL) return cursor_error(cursor, SQLITE_NOMEM, "out of memory");
    int result = cursor_error(cursor, SQLITE_ERROR, message);
    sqlite3_free(message);
    return result;
}

uint8_t sqlite_interrupted(void *context) {
    return sqlite3_is_interrupted((sqlite3 *)context) != 0;
}

/* The next row: from the spool when replaying, else from the host, saved to the spool. */
int cursor_advance(Cursor *cursor) {
    Table *table = (Table *)cursor->base.pVtab;
    if (cursor->read != NULL && cursor->complete) return replay_next(cursor);
    for (;;) {
        if (sqlite3_is_interrupted(table->db))
            return cursor_error(cursor, SQLITE_INTERRUPT, "interrupted");
        thinkthen_row row = THINKTHEN_ROW_INIT;
        thinkthen_error error = THINKTHEN_ERROR_INIT;
        int result = thinkthen_sql_call_poll(cursor->call, 10, sqlite_interrupted, table->db, &row, &error);
        if (sqlite3_is_interrupted(table->db)) {
            thinkthen_row_free(&row);
            thinkthen_error_free(&error);
            return cursor_error(cursor, SQLITE_INTERRUPT, "interrupted");
        }
        if (result == THINKTHEN_PENDING) continue;
        if (result == THINKTHEN_NEEDS_INPUT) {
            int code = source_chunk(cursor);
            if (code != SQLITE_OK) return code;
            continue;
        }
        if (result < 0) {
            char *message = NULL;
            int code = engine_error(&error, &message);
            if (code == SQLITE_NOMEM) return cursor_error(cursor, code, "out of memory");
            code = cursor_error(cursor, code, message);
            sqlite3_free(message);
            return code;
        }
        if (result == THINKTHEN_END) {
            cursor->complete = 1;
            cursor->eof = 1;
            sqlite3_reset(cursor->save);
            thinkthen_sql_call_free(cursor->call);
            cursor->call = NULL;
            return SQLITE_OK;
        }
        result = replay_save(cursor, &row);
        thinkthen_row_free(&row);
        if (result != SQLITE_OK) return result;
        ++cursor->rowid;
        cursor->eof = 0;
        return SQLITE_OK;
    }
}

int cursor_column(sqlite3_vtab_cursor *base,sqlite3_context *context,int column) {
    Cursor *cursor=(Cursor*)base;
    Table *table=(Table*)base->pVtab;
    int col_count=table->registration->is_run ? COL_COUNT + 1 : COL_COUNT;
    if(column>=col_count) {
        sqlite3_value *argument=cursor->arguments[table->arguments[column-col_count]];
        if(argument)sqlite3_result_value(context,argument);else sqlite3_result_null(context);
        return SQLITE_OK;
    }
    sqlite3_value *value=sqlite3_column_value(cursor->shown,column);
    sqlite3_result_value(context,value);
    /* The spool's last column says the answer is JSON; source, detail and rule always are. */
    int json=column==COL_ANSWER ? sqlite3_column_int(cursor->shown,COL_ANSWER_JSON) :
        column==COL_SOURCE || column==COL_DETAIL || column==COL_RULE;
    if(json && sqlite3_value_type(value)!=SQLITE_NULL)sqlite3_result_subtype(context,JSON_SUBTYPE);
    return SQLITE_OK;
}
