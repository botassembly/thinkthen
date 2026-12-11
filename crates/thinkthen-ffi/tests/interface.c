/* A C user's program: one call per answer, kept-only filter, answer meanings and
 * reused output variables. The test that runs it chooses the backend through the
 * environment, so the program names none. */
#include <thinkthen.h>
#include <inttypes.h>
#include <stdio.h>
#include <string.h>

static int failed(const char *step, const thinkthen_error *error) {
    fprintf(stderr, "%s: %d ", step, error->code);
    fwrite(error->message.data, 1, error->message.len, stderr);
    fputc('\n', stderr);
    return 1;
}

static int decide(const thinkthen_client *client) {
    bool is_green = false;
    int rc = thinkthen_decide(client, "Is the build green?", "The build passed.",
                              THINKTHEN_NUL_TERMINATED, &is_green, NULL);
    printf("decide rc=%d answer=%d\n", rc, is_green);
    thinkthen_error error = THINKTHEN_ERROR_INIT;
    bool untouched = true;
    rc = thinkthen_decide(client, "Is the build green?", "  \n", 3, &untouched, &error);
    printf("blank rc=%d code=%d answer=%d\n", rc, error.code, untouched);
    /* A question that is not UTF-8 is the same fault, with the same code, as in every C function. */
    rc = thinkthen_decide(client, "Ready \xff?", "The build passed.", THINKTHEN_NUL_TERMINATED,
                          &untouched, &error);
    printf("invalid rc=%d code=%d answer=%d\n", rc, error.code, untouched);
    thinkthen_error_free(&error);
    return 0;
}

static int filter(const thinkthen_client *client) {
    thinkthen_error error = THINKTHEN_ERROR_INIT;
    thinkthen_question *ready = NULL;
    thinkthen_call *call = NULL;
    if (thinkthen_question_new(THINKTHEN_FUNCTION_FILTER, "Ready?", THINKTHEN_NUL_TERMINATED, &ready, &error) != THINKTHEN_OK
        || thinkthen_question_set_cut(ready, 0.8, &error) != THINKTHEN_OK)
        return failed("question", &error);
    thinkthen_record_input records[5] = {
        {sizeof(thinkthen_record_input), THINKTHEN_RECORD_TEXT, "refund", 6},
        {sizeof(thinkthen_record_input), THINKTHEN_RECORD_TEXT, "parcel", 6},
        {sizeof(thinkthen_record_input), THINKTHEN_RECORD_TEXT, "uncertain", 9},
        {sizeof(thinkthen_record_input), THINKTHEN_RECORD_MISSING, NULL, 0},
        {sizeof(thinkthen_record_input), THINKTHEN_RECORD_TEXT, "   ", 3},
    };
    if (thinkthen_call_open_records_question(client, ready, NULL, records, 5, sizeof records[0],
                                             THINKTHEN_OFFSET_UTF8, &call, &error) != THINKTHEN_OK)
        return failed("open", &error);
    /* One row variable for every pull: passing it again frees what it held. */
    thinkthen_row complaint = THINKTHEN_ROW_INIT;
    int rc;
    while ((rc = thinkthen_call_next_kept(call, &complaint, &error)) == THINKTHEN_OK) {
        thinkthen_record_view original;
        if (thinkthen_row_original(&complaint, &original, NULL) != THINKTHEN_OK) return 1;
        printf("rc=%d position=%" PRIu64 " text=", rc, complaint.position);
        fwrite(original.data, 1, original.len, stdout);
        putchar('\n');
    }
    if (rc < 0) {
        printf("failed rc=%d\n", rc);
        if (thinkthen_call_next_kept(call, &complaint, &error) != THINKTHEN_END) return 1;
        while ((rc = thinkthen_call_next_failed(call, &complaint, &error)) == THINKTHEN_OK) {
            thinkthen_record_view original;
            if (thinkthen_row_original(&complaint, &original, NULL) != THINKTHEN_OK) return 1;
            printf("rc=%d position=%" PRIu64 " text=", -(int)complaint.error_code, complaint.position);
            fwrite(original.data, 1, original.len, stdout);
            putchar('\n');
        }
    }
    if (rc != THINKTHEN_END) return failed("next", &error);
    thinkthen_row_free(&complaint);
    thinkthen_error_free(&error);
    thinkthen_call_free(call);
    thinkthen_question_free(ready);
    return 0;
}

static int meanings(const thinkthen_client *client) {
    thinkthen_error error = THINKTHEN_ERROR_INIT;
    thinkthen_question *ready = NULL, *team = NULL;
    const char *const teams[] = {"billing", "shipping"};
    if (thinkthen_question_new(THINKTHEN_FUNCTION_DECIDE, "Ready?", THINKTHEN_NUL_TERMINATED, &ready, &error) != THINKTHEN_OK
        || thinkthen_question_set_yes_means(ready, "ready to ship", THINKTHEN_NUL_TERMINATED, &error) != THINKTHEN_OK
        || thinkthen_question_set_no_means(ready, "still failing", THINKTHEN_NUL_TERMINATED, &error) != THINKTHEN_OK
        || thinkthen_question_new(THINKTHEN_FUNCTION_CHOOSE, "Which team?", THINKTHEN_NUL_TERMINATED, &team, &error) != THINKTHEN_OK
        || thinkthen_question_set_choices(team, teams, 2, &error) != THINKTHEN_OK
        || thinkthen_question_set_description(team, "billing", THINKTHEN_NUL_TERMINATED,
                                              "charges and refunds", THINKTHEN_NUL_TERMINATED, &error) != THINKTHEN_OK)
        return failed("meanings", &error);
    int rc = thinkthen_question_set_description(team, "returns", THINKTHEN_NUL_TERMINATED,
                                                "a choice it does not have", THINKTHEN_NUL_TERMINATED, &error);
    printf("unknown rc=%d\n", rc);
    rc = thinkthen_question_set_yes_means(team, "yes", THINKTHEN_NUL_TERMINATED, &error);
    printf("choose yes rc=%d\n", rc);
    thinkthen_row row = THINKTHEN_ROW_INIT;
    rc = thinkthen_run_one(client, ready, "The build passed.", THINKTHEN_NUL_TERMINATED,
                           THINKTHEN_RECORD_TEXT, &row, &error);
    bool answer=false; if(rc==THINKTHEN_OK)rc=thinkthen_row_answer_bool(&row,&answer,&error);
    printf("ready rc=%d answer=%d\n", rc, answer);
    rc = thinkthen_run_one(client, team, "A refund.", THINKTHEN_NUL_TERMINATED,
                           THINKTHEN_RECORD_TEXT, &row, &error);
    printf("team rc=%d answer=", rc);
    printf("\"%s\"",thinkthen_row_string(&row));
    putchar('\n');
    thinkthen_row_free(&row);
    thinkthen_error_free(&error);
    thinkthen_question_free(ready);
    thinkthen_question_free(team);
    return 0;
}

/* The general call through the shared library: open it with a request, read its one
 * result as JSON, see its end, and free what the library gave. */
static int general(const thinkthen_client *client) {
    static const char request[] =
        "{\"operation\":\"ask\",\"records\":[\"The build passed.\"],"
        "\"question\":{\"function\":\"decide\",\"question\":\"Is the build green?\"}}";
    thinkthen_general *call = NULL;
    thinkthen_buffer result = {0}, error = {0};
    int rc = thinkthen_general_open(client, request, sizeof request - 1, &call, &error);
    if (rc != THINKTHEN_OK) {
        fprintf(stderr, "general open: %d ", rc);
        fwrite(error.data, 1, error.len, stderr);
        thinkthen_buffer_free(&error);
        return 1;
    }
    thinkthen_general_end_input(call);
    rc = thinkthen_general_next(call, &result, &error);
    printf("general rc=%d ", rc);
    fwrite(result.data, 1, result.len, stdout);
    putchar('\n');
    thinkthen_buffer_free(&result);
    printf("general end rc=%d\n", thinkthen_general_next(call, &result, &error));
    thinkthen_buffer_free(&error);
    thinkthen_general_free(call);
    return 0;
}

int main(int argc, char **argv) {
    if (argc < 2 || argc > 3) return 2;
    thinkthen_client *client = NULL;
    thinkthen_settings *settings = NULL;
    thinkthen_error error = THINKTHEN_ERROR_INIT;
    if (argc == 3 && thinkthen_settings_from_json(argv[2], THINKTHEN_NUL_TERMINATED, &settings, &error) != THINKTHEN_OK)
        return failed("settings", &error);
    int opened = thinkthen_client_open(settings, &client, &error);
    thinkthen_settings_free(settings);
    if (opened != THINKTHEN_OK) return failed("client", &error);
    static const struct {
        const char *name;
        int (*run)(const thinkthen_client *);
    } modes[] = {{"decide", decide}, {"filter", filter}, {"meanings", meanings}, {"general", general}};
    int status = 2;
    for (size_t index = 0; index < sizeof modes / sizeof modes[0]; index++)
        if (strcmp(argv[1], modes[index].name) == 0) status = modes[index].run(client);
    thinkthen_client_free(client);
    return status;
}
