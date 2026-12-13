/* Database callers use sized rows and the separate generated SQL declarations. */
#include "thinkthen_sql.h"
#include "thinkthen_sql.h"
#include <assert.h>
#include <string.h>
static void ok(int32_t result, thinkthen_error *error) { assert(result == THINKTHEN_OK); assert(error->code == 0); }
int main(void) {
    thinkthen_error error = {0}; error.struct_size = sizeof(error);
    thinkthen_client *client = NULL;
    const char *settings = "{\"backend\":\"stub\"}", *policy = "stub:*";
    ok(thinkthen_sql_client_open_with_policy((const char *)settings, strlen(settings), (const char *)policy, strlen(policy), &client, &error), &error);
    thinkthen_client *unrestricted = NULL;
    ok(thinkthen_sql_client_open((const char *)settings, strlen(settings), &unrestricted, &error), &error);
    thinkthen_client_free(unrestricted);
    thinkthen_question *question = NULL;
    ok(thinkthen_question_new(THINKTHEN_FUNCTION_DECIDE, (const char *)"{literal?", 9, &question, &error), &error);
    thinkthen_sql_call *call = NULL;
    ok(thinkthen_sql_call_open_question(client, question, NULL, &call, &error), &error);
    thinkthen_row row = {0}; row.struct_size = sizeof(row);
    assert(thinkthen_sql_call_poll(call, 20, NULL, NULL, &row, &error) == THINKTHEN_NEEDS_INPUT);
    const char invalid[] = {(char)0xff};
    thinkthen_sql_input records[] = {
        {THINKTHEN_RECORD_TEXT, (const char *)"evidence", 8},
        {THINKTHEN_RECORD_MISSING, NULL, 0},
        {THINKTHEN_RECORD_JSON, (const char *)"{broken", 7},
        {THINKTHEN_RECORD_TEXT, invalid, sizeof(invalid)}
    };
    ok(thinkthen_sql_call_send_chunk(call, records, sizeof(records)/sizeof(records[0]), &error), &error);
    thinkthen_sql_call_end_input(call);
    uint64_t position = 0;
    for (;;) {
        int32_t event = thinkthen_sql_call_poll(call, 20, NULL, NULL, &row, &error);
        if (event == THINKTHEN_END) break;
        if (event == THINKTHEN_PENDING) continue;
        ok(event, &error); assert(row.position == ++position);
        if (position > 1) {
            assert(row.status == THINKTHEN_STATUS_FAILED);
            assert(row.error_code == (position == 2 ? THINKTHEN_CODE_RECORD_MISSING : position == 3 ? THINKTHEN_CODE_RECORD_JSON : THINKTHEN_CODE_RECORD_INVALID));
        }
        thinkthen_row_free(&row);
    }
    assert(position == 4); thinkthen_sql_call_free(call);
    ok(thinkthen_sql_call_open_question(client, question, NULL, &call, &error), &error);
    assert(thinkthen_sql_call_set_raise_if_failed(call, 2, &error) < 0);
    assert(error.code == THINKTHEN_CODE_USAGE_ABI); thinkthen_error_free(&error);
    thinkthen_sql_call_free(call); thinkthen_question_free(question); thinkthen_client_free(client); return 0;
}
