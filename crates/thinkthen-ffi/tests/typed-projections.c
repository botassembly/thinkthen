/* This consumer has no JSON parser. It reads every answer and detail through the row readers. */
#include "thinkthen.h"
#include <assert.h>
#include <inttypes.h>
#include <math.h>
#include <stdio.h>
#include <string.h>

static void ok(int32_t result, thinkthen_error *error) { assert(result == THINKTHEN_OK); assert(error->code == 0); }
static void text(thinkthen_text value) {
    putchar('"');
    for (size_t i = 0; i < value.len; i++) {
        unsigned char c = value.data[i];
        if (c == '"' || c == '\\') printf("\\%c", c);
        else if (c < 32) printf("\\u%04x", c);
        else putchar(c);
    }
    putchar('"');
}
static void number(double value) {
    assert(isfinite(value)); char buffer[64];
    int size = snprintf(buffer, sizeof(buffer), "%.17g", value); assert(size > 0 && (size_t)size < sizeof(buffer));
    fputs(buffer, stdout); if (!strchr(buffer, '.') && !strchr(buffer, 'e') && !strchr(buffer, 'E')) fputs(".0", stdout);
}
static void label(thinkthen_probability value) { text(value.label); putchar(':'); number(value.probability); }
static void span(thinkthen_span value) {
    if (!value.present) { fputs("null", stdout); return; }
    fputs("{\"text\":", stdout); text(value.text); printf(",\"start\":%" PRIu64 ",\"end\":%" PRIu64 "}", value.start, value.end);
}
static void endpoint(thinkthen_endpoint value) {
    fputs("{\"text\":", stdout); text(value.text); printf(",\"start\":%" PRIu64 ",\"end\":%" PRIu64 ",\"kind\":", value.start, value.end); text(value.kind); putchar('}');
}
static void relation(thinkthen_relation value) {
    fputs("{\"source\":", stdout); endpoint(value.source); fputs(",\"target\":", stdout); endpoint(value.target); fputs(",\"relation\":", stdout); text(value.relation);
    fputs(",\"probability\":", stdout); number(value.probability); if (value.either) fputs(",\"either\":true", stdout); putchar('}');
}
static void names(const thinkthen_name *items, size_t count) {
    putchar('[');
    for (size_t i = 0; i < count; i++) {
        if (i) putchar(',');
        fputs("{\"text\":", stdout); text(items[i].text); printf(",\"start\":%" PRIu64 ",\"end\":%" PRIu64 ",\"kind\":", items[i].start, items[i].end); text(items[i].kind); fputs(",\"probability\":", stdout); number(items[i].probability); putchar('}');
    } putchar(']');
}
static void body(const thinkthen_row *, char **, size_t, thinkthen_error *);
static void answer(const thinkthen_row *row, char **entries, size_t entry_count, thinkthen_error *error) {
    size_t count = 0;
    switch (row->function) {
    /* No reader gives a filter's bool, so both print the row's text, true or false. */
    case THINKTHEN_FUNCTION_DECIDE: case THINKTHEN_FUNCTION_FILTER:
        fputs(thinkthen_row_string(row), stdout); break;
    case THINKTHEN_FUNCTION_CHOOSE: {
        thinkthen_text choice = {0}; ok(thinkthen_row_answer_choice_text(row, &choice, error), error); text(choice); break;
    }
    case THINKTHEN_FUNCTION_SCORE: {
        double result = 0; ok(thinkthen_row_answer_score(row, &result, error), error); number(result); break;
    }
    case THINKTHEN_FUNCTION_RANK: {
        uint64_t rank = 0; ok(thinkthen_row_answer_rank(row, &rank, error), error); printf("%" PRIu64, rank); break;
    }
    case THINKTHEN_FUNCTION_TAG: {
        const thinkthen_text *tags = NULL; ok(thinkthen_row_answer_tag_labels(row, &tags, &count, error), error); putchar('[');
        for (size_t i = 0; i < count; i++) { if (i) putchar(','); text(tags[i]); } putchar(']'); break;
    }
    case THINKTHEN_FUNCTION_FIND: {
        thinkthen_span found = {0}; ok(thinkthen_row_answer_span(row, &found, error), error); span(found); break;
    }
    case THINKTHEN_FUNCTION_RECOGNIZE: {
        const thinkthen_name *items = NULL; ok(thinkthen_row_answer_names(row, &items, &count, error), error); names(items, count); break;
    }
    case THINKTHEN_FUNCTION_RELATE: {
        const thinkthen_relation *items = NULL; ok(thinkthen_row_answer_relations(row, &items, &count, error), error); putchar('[');
        for (size_t i = 0; i < count; i++) { if (i) putchar(','); relation(items[i]); } putchar(']'); break;
    }
    case THINKTHEN_FUNCTION_ANNOTATE:
        putchar('{');
        for (size_t i = 0; i < entry_count; i++) {
            if (i) putchar(',');
            thinkthen_row child = THINKTHEN_ROW_INIT; ok(thinkthen_row_answer_entry(row, entries[i], THINKTHEN_NUL_TERMINATED, &child, error), error);
            text((thinkthen_text){entries[i], strlen(entries[i])}); fputs(":{", stdout); body(&child, NULL, 0, error); putchar('}'); thinkthen_row_free(&child);
        } putchar('}'); break;
    default: assert(0);
    }
}
static void detail(const thinkthen_row *row, thinkthen_error *error) {
    size_t count = 0;
    switch (row->function) {
    case THINKTHEN_FUNCTION_CHOOSE: case THINKTHEN_FUNCTION_TAG: {
        const thinkthen_probability *labels = NULL; ok(thinkthen_row_detail_labels(row, &labels, &count, error), error); fputs("{\"labels\":{", stdout);
        for (size_t i = 0; i < count; i++) { if (i) putchar(','); label(labels[i]); } fputs("}}", stdout); break;
    }
    case THINKTHEN_FUNCTION_SCORE: case THINKTHEN_FUNCTION_RANK: {
        const double *levels = NULL; ok(thinkthen_row_detail_levels(row, &levels, &count, error), error); fputs("{\"levels\":[", stdout);
        for (size_t i = 0; i < count; i++) { if (i) putchar(','); number(levels[i]); } fputs("]}", stdout); break;
    }
    case THINKTHEN_FUNCTION_RECOGNIZE: {
        thinkthen_recognition_detail found = {0}; ok(thinkthen_row_detail_pieces(row, &found, error), error); fputs("{\"pieces\":[", stdout);
        for (size_t i = 0; i < found.piece_count; i++) {
            if (i) putchar(',');
            thinkthen_piece_detail piece = found.pieces[i]; fputs("{\"text\":", stdout); text(piece.span.text); printf(",\"start\":%" PRIu64 ",\"end\":%" PRIu64 ",\"tags\":{", piece.span.start, piece.span.end);
            for (size_t j = 0; j < piece.tag_count; j++) { if (j) putchar(','); label(piece.tags[j]); } fputs("}}", stdout);
        }
        fputs("],\"names\":[", stdout);
        for (size_t i = 0; i < found.name_count; i++) {
            if (i) putchar(',');
            thinkthen_kind_detail name = found.names[i]; fputs("{\"text\":", stdout); text(name.span.text); printf(",\"start\":%" PRIu64 ",\"end\":%" PRIu64 ",\"kinds\":{", name.span.start, name.span.end);
            for (size_t j = 0; j < name.kind_count; j++) { if (j) putchar(','); label(name.kinds[j]); } fputs("}}", stdout);
        } fputs("]}", stdout); break;
    }
    case THINKTHEN_FUNCTION_RELATE: {
        const thinkthen_name *items = NULL; ok(thinkthen_row_detail_names(row, &items, &count, error), error); fputs("{\"names\":", stdout); names(items, count);
        const thinkthen_relation *pairs = NULL; ok(thinkthen_row_detail_pairs(row, &pairs, &count, error), error); fputs(",\"pairs\":[", stdout);
        for (size_t i = 0; i < count; i++) { if (i) putchar(','); relation(pairs[i]); } fputs("]}", stdout); break;
    }
    default: assert(0);
    }
}
static void body(const thinkthen_row *row, char **entries, size_t entry_count, thinkthen_error *error) {
    printf("\"function\":%u,\"status\":%u", row->function, row->status);
    if (row->status == THINKTHEN_STATUS_FAILED) {
        thinkthen_error failure = THINKTHEN_ERROR_INIT; assert(thinkthen_row_err_if_failed(row, &failure) < 0);
        fputs(",\"error\":{\"code\":\"", stdout); fputs(thinkthen_code_name(failure.code), stdout); putchar('"'); if (failure.http_status) printf(",\"http_status\":%u", failure.http_status); putchar('}'); thinkthen_error_free(&failure); return;
    }
    if (row->status == THINKTHEN_STATUS_ANSWERED) { fputs(",\"answer\":", stdout); answer(row, entries, entry_count, error); }
    if (!isnan(row->probability)) { fputs(",\"probability\":", stdout); number(row->probability); }
    uint8_t has_detail = 0; ok(thinkthen_row_has_detail(row, &has_detail, error), error); if (has_detail) { fputs(",\"detail\":", stdout); detail(row, error); }
}
/* Records come hex-encoded, so text may hold NUL; this decodes in place and gives the length. */
static size_t unhex(char *data) {
    size_t len = 0;
    for (unsigned byte = 0; data[2 * len] && sscanf(data + 2 * len, "%2x", &byte) == 1; len++) data[len] = (char)byte;
    return len;
}
/* argv: settings, a saved toolbox, then C to cancel, R<run name>, F<annotate field>, E<entry>
 * for an annotate question of those toolbox entries (otherwise the entry q), and records as
 * T<hex text>, J<hex JSON> or N for missing. */
int main(int argc, char **argv) {
    assert(argc >= 3); assert(thinkthen_abi_compatible(THINKTHEN_ABI_VERSION, thinkthen_abi_version()));
    thinkthen_error error = THINKTHEN_ERROR_INIT;
    thinkthen_record_input records[64]; char *entries[16]; size_t count = 0, entry_count = 0;
    const char *field = NULL; thinkthen_text run = {0}; int cancelled = 0;
    for (int i = 3; i < argc; i++) {
        char *arg = argv[i];
        if (arg[0] == 'C') cancelled = 1;
        else if (arg[0] == 'R') run = (thinkthen_text){arg + 1, strlen(arg + 1)};
        else if (arg[0] == 'F') field = arg + 1;
        else if (arg[0] == 'E') { assert(entry_count < 16); entries[entry_count++] = arg + 1; }
        else {
            assert(count < 64 && (arg[0] == 'T' || arg[0] == 'J' || arg[0] == 'N'));
            thinkthen_record_kind kind = arg[0] == 'T' ? THINKTHEN_RECORD_TEXT : arg[0] == 'J' ? THINKTHEN_RECORD_JSON : THINKTHEN_RECORD_MISSING;
            records[count++] = (thinkthen_record_input){sizeof(thinkthen_record_input), kind, arg + 1, unhex(arg + 1)};
        }
    }
    thinkthen_settings *settings = NULL; thinkthen_client *client = NULL; thinkthen_toolbox *toolbox = NULL; thinkthen_question *question = NULL;
    ok(thinkthen_settings_from_json(argv[1], THINKTHEN_NUL_TERMINATED, &settings, &error), &error);
    ok(thinkthen_client_open(settings, &client, &error), &error); thinkthen_settings_free(settings);
    ok(thinkthen_toolbox_from_json(argv[2], THINKTHEN_NUL_TERMINATED, &toolbox, &error), &error);
    if (entry_count == 0) ok(thinkthen_toolbox_select(toolbox, "q", 1, &question, &error), &error);
    else {
        ok(thinkthen_question_new(THINKTHEN_FUNCTION_ANNOTATE, NULL, 0, &question, &error), &error);
        if (field) ok(thinkthen_question_set_field(question, field, THINKTHEN_NUL_TERMINATED, &error), &error);
        for (size_t i = 0; i < entry_count; i++) {
            thinkthen_question *entry = NULL; ok(thinkthen_toolbox_select(toolbox, entries[i], THINKTHEN_NUL_TERMINATED, &entry, &error), &error);
            ok(thinkthen_question_add_entry(question, entries[i], THINKTHEN_NUL_TERMINATED, entry, &error), &error); thinkthen_question_free(entry);
        }
    }
    thinkthen_toolbox_free(toolbox);
    thinkthen_call *call = NULL;
    ok(thinkthen_call_open_records_question(client, question, run.data ? &run : NULL, records, count, sizeof records[0], THINKTHEN_OFFSET_CODE_POINTS, &call, &error), &error);
    thinkthen_question_free(question); thinkthen_client_free(client);
    if (cancelled) thinkthen_call_cancel(call);
    for (;;) {
        thinkthen_row row = THINKTHEN_ROW_INIT;
        int32_t result = thinkthen_call_next(call, &row, &error);
        if (result == THINKTHEN_END) break;
        if (result < 0) {
            assert(row.private_data == NULL);
            int32_t terminal_code = error.code;
            printf("{\"error\":\"%s\"", thinkthen_code_name(error.code));
            if (error.http_status) printf(",\"http_status\":%u", error.http_status);
            puts("}");
            assert(thinkthen_call_next(call, &row, &error) == result);
            assert(error.code == terminal_code);
            thinkthen_error_free(&error);
            break;
        }
        ok(result, &error);
        putchar('{'); body(&row, entries, entry_count, &error); printf(",\"position\":%" PRIu64, row.position);
        thinkthen_id id = {0}; ok(thinkthen_row_id(&row, &id, &error), &error);
        if (id.kind != THINKTHEN_ID_ABSENT) { fputs(",\"id\":", stdout); if (id.kind == THINKTHEN_ID_STRING) text(id.text); else if (id.kind == THINKTHEN_ID_SIGNED) printf("%" PRId64, id.signed_value); else { assert(id.kind == THINKTHEN_ID_UNSIGNED); printf("%" PRIu64, id.unsigned_value); } }
        thinkthen_source source = {0}; ok(thinkthen_row_source(&row, &source, &error), &error); printf(",\"source\":{\"backend\":%u,\"model\":", source.backend); text(source.model); fputs(",\"question_identity\":", stdout); text(source.question_identity);
        thinkthen_text name = {0}; ok(thinkthen_row_source_name(&row, &name, &error), &error);
        if (name.data) { fputs(",\"name\":", stdout); text(name); }
        fputs("}}\n", stdout);
        thinkthen_row_free(&row);
    }
    thinkthen_call_free(call); thinkthen_error_free(&error); return 0;
}
