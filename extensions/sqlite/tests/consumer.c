#define _POSIX_C_SOURCE 200809L
#include <sqlite3.h>
#include "../src/source_limits.h"
#include <pthread.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

/* An installed SQLite host, controlled by JSON lines from the outside tests. */
static sqlite3 *database;
static sqlite3_int64 ticks;
static sqlite3_stmt *cursors[2];

static void tick(sqlite3_context *context, int argc, sqlite3_value **values) {
    (void)argc;
    ++ticks;
    sqlite3_result_value(context, values[0]);
}

static void source_chunk_limit(sqlite3_context *context, int argc, sqlite3_value **values) {
    (void)argc; (void)values;
    sqlite3_result_int(context, TT_SOURCE_CHUNK_RECORDS);
}

static void native_memory(sqlite3_context *context, int argc, sqlite3_value **values) {
    (void)argc; (void)values;
    sqlite3_result_int64(context, sqlite3_memory_used());
}

static void tick_count(sqlite3_context *context, int argc, sqlite3_value **values) {
    (void)argc; (void)values;
    sqlite3_result_int64(context, ticks);
}

static void *interrupt_connection(void *context) {
    (void)context;
    if (getchar() == 'i') sqlite3_interrupt(database);
    return NULL;
}

/* Replies are JSON written here; a real keeps its decimal point, so it reads back as a real. */
static void emit_text(const char *text, size_t length) {
    putchar('"');
    for (size_t n = 0; n < length; ++n) {
        unsigned char c = (unsigned char)text[n];
        if (c == '"' || c == '\\') printf("\\%c", c);
        else if (c < 0x20) printf("\\u%04x", c);
        else putchar(c);
    }
    putchar('"');
}

static void emit_column(sqlite3_stmt *statement, int index) {
    char digits[32];
    switch (sqlite3_column_type(statement, index)) {
    case SQLITE_INTEGER: printf("%lld", (long long)sqlite3_column_int64(statement, index)); break;
    case SQLITE_FLOAT:
        snprintf(digits, sizeof(digits), "%.17g", sqlite3_column_double(statement, index));
        printf("%s%s", digits, strpbrk(digits, ".eE") ? "" : ".0");
        break;
    case SQLITE_TEXT: emit_text((const char *)sqlite3_column_text(statement, index),
                                (size_t)sqlite3_column_bytes(statement, index)); break;
    default: fputs("null", stdout);
    }
}

/* command holds the line's fields; parameters its parameters, read with SQLite's JSON functions. */
static void run(sqlite3_stmt *command, sqlite3_stmt *parameters) {
    const char *operation = (const char *)sqlite3_column_text(command, 1);
    int index = sqlite3_column_int(command, 2);
    if (index < 0 || index > 1) exit(3);
    if (sqlite3_column_int(command, 3)) sqlite3_interrupt(database);
    int opening = operation != NULL && strcmp(operation, "open") == 0;
    int stepping = operation != NULL && strcmp(operation, "step") == 0;
    int closing = operation != NULL && strcmp(operation, "close") == 0;
    sqlite3_stmt *statement = NULL;
    int result = SQLITE_OK;
    if (closing) {
        result = sqlite3_finalize(cursors[index]);
        cursors[index] = NULL;
    } else if (stepping) statement = cursors[index];
    else {
        result = sqlite3_prepare_v2(database, (const char *)sqlite3_column_text(command, 0), -1, &statement, NULL);
        for (int n = 1; result == SQLITE_OK && sqlite3_step(parameters) == SQLITE_ROW; ++n) {
            const char *type = (const char *)sqlite3_column_text(parameters, 0);
            if (strcmp(type, "text") == 0) result = sqlite3_bind_text(statement, n,
                (const char *)sqlite3_column_text(parameters, 1), sqlite3_column_bytes(parameters, 1), SQLITE_TRANSIENT);
            else if (strcmp(type, "integer") == 0) result = sqlite3_bind_int64(statement, n, sqlite3_column_int64(parameters, 1));
            else if (strcmp(type, "real") == 0) result = sqlite3_bind_double(statement, n, sqlite3_column_double(parameters, 1));
            else if (strcmp(type, "object") == 0) result = sqlite3_bind_blob(statement, n, "blob", 4, SQLITE_STATIC);
            else result = sqlite3_bind_null(statement, n);
        }
        sqlite3_reset(parameters);
    }
    int running = !closing && result == SQLITE_OK && statement != NULL;
    fputs("{\"columns\":[", stdout);
    for (int n = 0; running && n < sqlite3_column_count(statement); ++n) {
        if (n) putchar(',');
        const char *name = sqlite3_column_name(statement, n);
        emit_text(name, strlen(name));
    }
    fputs("],\"rows\":[", stdout);
    if (running) {
        pthread_t thread;
        int interruptible = sqlite3_column_int(command, 4);
        if (interruptible && pthread_create(&thread, NULL, interrupt_connection, NULL) != 0) exit(3);
        for (int row = 0; (result = sqlite3_step(statement)) == SQLITE_ROW; ++row) {
            printf("%s[", row ? "," : "");
            for (int n = 0; n < sqlite3_column_count(statement); ++n) {
                if (n) putchar(',');
                emit_column(statement, n);
            }
            putchar(']');
            if (opening || stepping) break;
        }
        if (interruptible) pthread_join(thread, NULL);
    }
    /* Save the diagnostic before finalize can replace it. */
    char *message = sqlite3_mprintf("%s", sqlite3_errmsg(database));
    if (message == NULL) exit(3);
    if (opening) cursors[index] = statement;
    else if (!stepping && !closing) sqlite3_finalize(statement);
    printf("],\"code\":%d,\"message\":", result);
    emit_text(message, strlen(message));
    puts("}");
    sqlite3_free(message);
}

int main(int argc, char **argv) {
    if ((argc != 2 && argc != 3) || sqlite3_open(":memory:", &database) != SQLITE_OK) return 2;
    sqlite3_enable_load_extension(database, 1);
    char *error = NULL;
    if (sqlite3_load_extension(database, argv[1], "sqlite3_thinkthensqlite_init", &error) != SQLITE_OK) {
        if (argc == 3) {
            sqlite3_free(error);
            sqlite3_stmt *statement = NULL;
            if (sqlite3_prepare_v2(database, "SELECT * FROM thinkthen_decide('SELECT 1 AS record','Ready?')", -1, &statement, NULL) == SQLITE_OK) return 3;
            sqlite3_finalize(statement);
            if (sqlite3_prepare_v2(database, "SELECT thinkthen_set('backend','stub')", -1, &statement, NULL) == SQLITE_OK) return 3;
            sqlite3_finalize(statement);
            if (sqlite3_prepare_v2(database, "SELECT count(*) FROM pragma_module_list WHERE name GLOB 'thinkthen_*'", -1, &statement, NULL) != SQLITE_OK ||
                sqlite3_step(statement) != SQLITE_ROW || sqlite3_column_int(statement, 0) != 0) return 3;
            sqlite3_finalize(statement);
            if (sqlite3_exec(database, "CREATE TABLE reused(value); INSERT INTO reused VALUES(1)", NULL, NULL, NULL) != SQLITE_OK) return 3;
            return sqlite3_close(database) == SQLITE_OK ? 0 : 3;
        }
        fprintf(stderr, "%s\n", error);
        sqlite3_free(error);
        return 2;
    }
    if (argc == 3) return 3;
    sqlite3_enable_load_extension(database, 0);
    sqlite3_create_function(database, "source_chunk_limit", 0, SQLITE_UTF8, NULL, source_chunk_limit, NULL, NULL);
    sqlite3_create_function(database, "tick", 1, SQLITE_UTF8, NULL, tick, NULL, NULL);
    sqlite3_create_function(database, "tick_count", 0, SQLITE_UTF8, NULL, tick_count, NULL, NULL);
    sqlite3_create_function(database, "native_memory", 0, SQLITE_UTF8, NULL, native_memory, NULL, NULL);
    sqlite3 *commands = NULL;
    sqlite3_stmt *command = NULL, *parameters = NULL;
    if (sqlite3_open(":memory:", &commands) != SQLITE_OK ||
        sqlite3_prepare_v2(commands, "SELECT ?1->>'$.sql',?1->>'$.operation',?1->>'$.slot',"
            "?1->>'$.interrupt_before',?1->>'$.interruptible'", -1, &command, NULL) != SQLITE_OK ||
        sqlite3_prepare_v2(commands, "SELECT type,atom FROM json_each(?1,'$.parameters')", -1, &parameters, NULL) != SQLITE_OK)
        return 3;
    char *line = NULL;
    size_t capacity = 0;
    ssize_t length;
    while ((length = getline(&line, &capacity, stdin)) >= 0) {
        if (line[0] == '\n') continue;
        if (sqlite3_bind_text(command, 1, line, (int)length, SQLITE_STATIC) != SQLITE_OK ||
            sqlite3_bind_text(parameters, 1, line, (int)length, SQLITE_STATIC) != SQLITE_OK ||
            sqlite3_step(command) != SQLITE_ROW) return 3;
        run(command, parameters);
        fflush(stdout);
        sqlite3_reset(command);
    }
    free(line);
    sqlite3_finalize(command);
    sqlite3_finalize(parameters);
    sqlite3_close(commands);
    for (int n = 0; n < 2; ++n) sqlite3_finalize(cursors[n]);
    if (sqlite3_close(database) != SQLITE_OK) return 3;
    return 0;
}
