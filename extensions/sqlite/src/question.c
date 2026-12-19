#include "internal.h"
#include <string.h>

/* The arguments that belong to the call, not the question. */
int call_argument(int argument) {
    return argument == ARG_SOURCE || argument == ARG_ROUTINE ||
        (argument >= ARG_PARAMS && argument <= ARG_NAME) ||
        argument == ARG_DISTINCT || argument == ARG_MAX_ASKS || argument == ARG_RAISE;
}

static int bytes_contains(const uint8_t *haystack, size_t haystack_len, const char *needle, size_t needle_len) {
    if (needle_len == 0) return 1;
    if (haystack == NULL || haystack_len < needle_len) return 0;
    size_t limit = haystack_len - needle_len;
    for (size_t i = 0; i <= limit; i++) {
        if (haystack[i] == (uint8_t)needle[0] && memcmp(haystack + i, needle, needle_len) == 0)
            return 1;
    }
    return 0;
}

static int routine_open(Cursor *cursor) {
    Table *table = (Table *)cursor->base.pVtab;
    thinkthen_error error = THINKTHEN_ERROR_INIT;
    thinkthen_sql_routine *routine = NULL;
    thinkthen_buffer description = {0};
    sqlite3_value *id_val = cursor->arguments[ARG_ROUTINE];
    const char *id_text = (const char *)sqlite3_value_text(id_val);
    size_t id_len = (size_t)sqlite3_value_bytes(id_val);
    if (id_text == NULL) return cursor_error(cursor, SQLITE_NOMEM, "out of memory");
    if (memchr(id_text, '\0', id_len) != NULL)
        return usage_error(cursor, "routine_id must not contain a zero byte");
    int code = thinkthen_sql_routine_open(NULL, 0, id_text, id_len, &routine, &error);
    if (code == THINKTHEN_OK)
        code = thinkthen_sql_routine_describe(routine, &description, &error);
    if (code == THINKTHEN_OK && !cursor->arguments[ARG_FORMAT] &&
        bytes_contains(description.data, description.len, "\"scalar_text\":false",
            sizeof("\"scalar_text\":false") - 1))
        cursor->json = 1;
    thinkthen_buffer_free(&description);
    thinkthen_sql_cell distinct = { .kind = THINKTHEN_SQL_NULL };
    int has_distinct = 0;
    if (code == THINKTHEN_OK && cursor->arguments[ARG_DISTINCT] != NULL) {
        sqlite3_value *arg = cursor->arguments[ARG_DISTINCT];
        if (sqlite3_value_type(arg) == SQLITE_INTEGER) {
            sqlite3_int64 val = sqlite3_value_int64(arg);
            if (val == 1) {
                distinct = (thinkthen_sql_cell){ .kind = THINKTHEN_SQL_BOOLEAN, .boolean = 1 };
            } else if (val == 0) {
                distinct = (thinkthen_sql_cell){ .kind = THINKTHEN_SQL_BOOLEAN, .boolean = 0 };
            } else {
                distinct = sql_cell(arg);
            }
        } else {
            distinct = sql_cell(arg);
        }
        has_distinct = 1;
    }
    int64_t max_asks = 0;
    if (code == THINKTHEN_OK && cursor->arguments[ARG_MAX_ASKS] != NULL) {
        max_asks = sqlite3_value_int64(cursor->arguments[ARG_MAX_ASKS]);
        if (max_asks <= 0) {
            thinkthen_sql_routine_free(routine);
            return usage_error(cursor, "max_asks_per_record must be a positive integer");
        }
    }
    if (code == THINKTHEN_OK)
        code = thinkthen_sql_call_open_routine(table->registration->connection->client, routine,
            has_distinct ? &distinct : NULL, max_asks, &cursor->call, &error);
    thinkthen_sql_routine_free(routine);
    if (code == THINKTHEN_OK && cursor->arguments[ARG_RAISE]) {
        sqlite3_int64 enabled = sqlite3_value_int64(cursor->arguments[ARG_RAISE]);
        if (enabled != 0 && enabled != 1) return usage_error(cursor, "raise_if_failed must be 0 or 1");
        code = thinkthen_sql_call_set_raise_if_failed(cursor->call, (uint8_t)enabled, &error);
    }
    if (code == THINKTHEN_OK) return SQLITE_OK;
    char *message = NULL;
    int result = engine_error(&error, &message);
    result = cursor_error(cursor, result, message ? message : "out of memory");
    sqlite3_free(message);
    return result;
}

int question_open(Cursor *cursor) {
    Table *table=(Table*)cursor->base.pVtab;
    if (table->registration->is_run) return routine_open(cursor);
    thinkthen_error error=THINKTHEN_ERROR_INIT;
    thinkthen_question *question=NULL;
    thinkthen_sql_argument arguments[ARG_COUNT + 2];
    size_t count=0;
    for(int argument=0;argument<ARG_COUNT;argument++) {
        if(!cursor->arguments[argument] || call_argument(argument))continue;
        arguments[count].name=(thinkthen_text){argument_names[argument],strlen(argument_names[argument])};
        arguments[count++].value=sql_cell(cursor->arguments[argument]);
    }
    if (cursor->arguments[ARG_CHOICES_COLUMN]) {
        arguments[count].name = (thinkthen_text){"field", 5};
        arguments[count++].value = (thinkthen_sql_cell){.kind = THINKTHEN_SQL_TEXT, .text = {"/text", 5}};
        arguments[count].name = (thinkthen_text){"choices_field", 13};
        arguments[count++].value = (thinkthen_sql_cell){.kind = THINKTHEN_SQL_TEXT, .text = {"/candidates", 11}};
    }
    int code=thinkthen_sql_question_from_arguments(table->registration->id,arguments,count,&question,&error);
    if(code==THINKTHEN_OK && table->registration->id==THINKTHEN_FUNCTION_ANNOTATE) {
        thinkthen_text shape[COL_COUNT];
        for(size_t n=0;n<COL_COUNT;n++){shape[n].data=tt_columns[n];shape[n].len=strcspn(tt_columns[n]," ");}
        code=thinkthen_question_validate_table_columns(question,shape,COL_COUNT,NULL,0,&error);
    }
    if(code==THINKTHEN_OK) {
        sqlite3_value *name=cursor->arguments[ARG_NAME];
        thinkthen_text text=name?(thinkthen_text){(const char*)sqlite3_value_text(name),(size_t)sqlite3_value_bytes(name)}:(thinkthen_text){0};
        code=thinkthen_sql_call_open_question(table->registration->connection->client,question,name?&text:NULL,&cursor->call,&error);
    }
    if(code==THINKTHEN_OK && cursor->arguments[ARG_RAISE]) {
        sqlite3_int64 enabled=sqlite3_value_int64(cursor->arguments[ARG_RAISE]);
        if(enabled!=0 && enabled!=1){thinkthen_question_free(question);return usage_error(cursor,"raise_if_failed must be 0 or 1");}
        code=thinkthen_sql_call_set_raise_if_failed(cursor->call,(uint8_t)enabled,&error);
    }
    thinkthen_question_free(question);
    if(code==THINKTHEN_OK)return SQLITE_OK;
    char *message=NULL;int result=engine_error(&error,&message);
    result=cursor_error(cursor,result,message?message:"out of memory");sqlite3_free(message);return result;
}
