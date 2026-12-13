#define _POSIX_C_SOURCE 200809L
#include <assert.h>
#include <pthread.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <thinkthen.h>

static void print_buffer(const thinkthen_buffer *buffer) {
    if (buffer->len) assert(fwrite(buffer->data, 1, buffer->len, stdout) == buffer->len);
}

static void print_error(thinkthen_error *error) {
    assert(error->code != 0 && error->message.len != 0);
    printf("{\"error\":{\"code\":\"%s\"}}\n", thinkthen_code_name(error->code));
    thinkthen_error_free(error);
    assert(error->code == 0 && error->message.data == NULL && error->message.len == 0);
}

static char *line(void) {
    char *text = NULL;
    size_t size = 0;
    ssize_t len = getline(&text, &size, stdin);
    if (len < 0) { free(text); return NULL; }
    if (len && text[len - 1] == '\n') text[len - 1] = '\0';
    return text;
}

/* The saved row, and for recognize its first name's offsets in the call's units. */
static void print_row(thinkthen_row *row) {
    thinkthen_buffer json={0};
    assert(thinkthen_row_to_json(row,&json,NULL)==THINKTHEN_OK);
    fputs("{\"fields\":",stdout);print_buffer(&json);
    const thinkthen_name *names=NULL;size_t count=0;
    if(row->function==THINKTHEN_FUNCTION_RECOGNIZE && thinkthen_row_answer_names(row,&names,&count,NULL)==THINKTHEN_OK && count)
        printf(",\"start\":%llu,\"end\":%llu",(unsigned long long)names[0].start,(unsigned long long)names[0].end);
    printf(",\"position\":%llu}\n",(unsigned long long)row->position);
    thinkthen_buffer_free(&json);thinkthen_row_free(row);
    assert(row->private_data==NULL);
    assert(row->struct_size == sizeof *row);
}

static void *cancel_on_input(void *opaque) {
    assert(getchar() == 'x');
    thinkthen_call_cancel(opaque);
    return NULL;
}

static void *release_error(void *opaque) {
    thinkthen_error *error = opaque;
    assert(error->message.len != 0);
    /* Buffers are counted, so do not read them as NUL-terminated strings. */
    print_error(error);
    return NULL;
}

static thinkthen_client *stub_client(thinkthen_error *error) {
    thinkthen_settings *settings = NULL;
    thinkthen_client *client = NULL;
    assert(thinkthen_settings_new(&settings, error) == THINKTHEN_OK);
    assert(thinkthen_settings_set_backend(settings, THINKTHEN_BACKEND_STUB, error) == THINKTHEN_OK);
    assert(thinkthen_client_open(settings, &client, error) == THINKTHEN_OK);
    thinkthen_settings_free(settings);
    return client;
}

static thinkthen_question *ready(thinkthen_error *error) {
    thinkthen_question *question = NULL;
    assert(thinkthen_question_new(THINKTHEN_FUNCTION_DECIDE, (const char *)"Ready?", 6, &question, error) == THINKTHEN_OK);
    return question;
}

static void ownership(void) {
    thinkthen_call *call = NULL, *invalid_call = NULL;
    thinkthen_error error = {.struct_size = sizeof error};
    thinkthen_client *client = stub_client(&error);
    thinkthen_question *question = ready(&error);
    assert(thinkthen_call_open_question(client, question, NULL, THINKTHEN_OFFSET_CODE_POINTS, &call, &error) == THINKTHEN_OK);
    assert(thinkthen_call_open_question(client, question, NULL, THINKTHEN_OFFSET_CODE_POINTS, &invalid_call, &error) == THINKTHEN_OK);
    thinkthen_question_free(question);
    thinkthen_client_free(client);
    assert(thinkthen_call_send_text(call, NULL, 0, &error) < 0);
    assert(error.code == THINKTHEN_CODE_USAGE_ABI);
    thinkthen_error saved = error;
    error = (thinkthen_error){.struct_size = sizeof error};
    thinkthen_row row = {.struct_size = sizeof row};
    assert(thinkthen_call_next(call, &row, &error) == THINKTHEN_NEEDS_INPUT);
    char text[] = "raw \"quoted\" 😀\n";
    assert(thinkthen_call_send_text(call, (const char *)text, sizeof text - 1, &error) == THINKTHEN_OK);
    memset(text, 'x', sizeof text - 1);
    thinkthen_call_end_input(call);
    thinkthen_call_end_input(call);
    assert(thinkthen_call_next(call, &row, &error) == THINKTHEN_OK);
    thinkthen_row saved_row = row;
    row = (thinkthen_row){.struct_size = sizeof row};
    assert(thinkthen_call_next(call, &row, &error) == THINKTHEN_END);
    assert(thinkthen_call_next(call, &row, &error) == THINKTHEN_END);
    thinkthen_call_free(call);
    print_row(&saved_row);
    assert(thinkthen_call_next(invalid_call, &row, &error) == THINKTHEN_NEEDS_INPUT);
    const char invalid[] = {(char)0xff};
    assert(thinkthen_call_send_text(invalid_call, invalid, sizeof invalid, &error) == THINKTHEN_OK);
    thinkthen_call_end_input(invalid_call);
    assert(thinkthen_call_next(invalid_call, &row, &error) == THINKTHEN_OK);
    assert(row.status == THINKTHEN_STATUS_FAILED && row.error_code == THINKTHEN_CODE_RECORD_INVALID);
    saved_row = row;
    row = (thinkthen_row){.struct_size = sizeof row};
    assert(thinkthen_call_next(invalid_call, &row, &error) == THINKTHEN_END);
    thinkthen_call_free(invalid_call);
    print_row(&saved_row);
    pthread_t reader;
    assert(pthread_create(&reader, NULL, release_error, &saved) == 0);
    assert(pthread_join(reader, NULL) == 0);
    thinkthen_error_free(&saved);
    thinkthen_error_free(NULL);
    thinkthen_row_free(NULL);
    thinkthen_call_free(NULL);
    thinkthen_client_free(NULL);
}

/* Each worker owns its calls and rows; only the immutable client is shared. */
typedef struct {
    thinkthen_client *client;
    thinkthen_question *question;
    pthread_mutex_t lock;
    pthread_cond_t start;
    int ready;
} concurrent_worker;

static void *run_concurrent(void *opaque) {
    concurrent_worker *worker = opaque;
    assert(pthread_mutex_lock(&worker->lock) == 0);
    while (!worker->ready) assert(pthread_cond_wait(&worker->start, &worker->lock) == 0);
    assert(pthread_mutex_unlock(&worker->lock) == 0);
    for (size_t iteration = 0; iteration < 8; ++iteration) {
        thinkthen_call *call = NULL;
        thinkthen_error error = {.struct_size = sizeof error};
        const thinkthen_record_input record = THINKTHEN_TEXT_RECORD("shared client");
        assert(thinkthen_call_open_records_question(worker->client, worker->question, NULL, &record, 1, sizeof record,
                                                    THINKTHEN_OFFSET_UTF8, &call, &error) == THINKTHEN_OK);
        thinkthen_row row = {.struct_size = sizeof row};
        assert(thinkthen_call_next(call, &row, &error) == THINKTHEN_OK);
        assert(row.status == THINKTHEN_STATUS_ANSWERED && row.position == 1);
        bool answer=false;assert(thinkthen_row_answer_bool(&row,&answer,&error)==THINKTHEN_OK);
        thinkthen_row_free(&row);
        assert(thinkthen_call_next(call, &row, &error) == THINKTHEN_END);
        assert(error.code == 0);
        thinkthen_call_free(call);
    }
    return NULL;
}

static void concurrent(void) {
    thinkthen_error error = {.struct_size = sizeof error};
    thinkthen_client *client = stub_client(&error);
    thinkthen_question *question = ready(&error);
    assert(thinkthen_question_set_cut(question, 0.5, &error) == THINKTHEN_OK);
    pthread_t threads[4];
    concurrent_worker worker = {.client = client, .question = question, .lock = PTHREAD_MUTEX_INITIALIZER,
                                .start = PTHREAD_COND_INITIALIZER, .ready = 0};
    for (size_t index = 0; index < 4; ++index)
        assert(pthread_create(&threads[index], NULL, run_concurrent, &worker) == 0);
    assert(pthread_mutex_lock(&worker.lock) == 0);
    worker.ready = 1;
    assert(pthread_cond_broadcast(&worker.start) == 0);
    assert(pthread_mutex_unlock(&worker.lock) == 0);
    for (size_t index = 0; index < 4; ++index)
        assert(pthread_join(threads[index], NULL) == 0);
    assert(pthread_cond_destroy(&worker.start) == 0);
    assert(pthread_mutex_destroy(&worker.lock) == 0);
    thinkthen_question_free(question);
    thinkthen_client_free(client);
    puts("{\"concurrent\":true,\"rows\":32}");
}

int main(int argc, char **argv) {
    assert(argc == 2);
    assert(thinkthen_abi_compatible(THINKTHEN_ABI_VERSION, thinkthen_abi_version()));
    if (strcmp(argv[1], "concurrent") == 0) { concurrent(); return 0; }
    if (strcmp(argv[1], "ownership") == 0) { ownership(); return 0; }
    /* Settings JSON, then the question saved as the toolbox entry q, then records. */
    char *settings = line();
    char *request = line();
    assert(settings != NULL && request != NULL);
    thinkthen_settings *options = NULL;
    thinkthen_client *client = NULL;
    thinkthen_call *call = NULL;
    thinkthen_error error = {.struct_size = sizeof error};
    int32_t status = thinkthen_settings_from_json((const char *)settings, strlen(settings), &options, &error);
    free(settings);
    if (status == THINKTHEN_OK) status = thinkthen_client_open(options, &client, &error);
    thinkthen_settings_free(options);
    if (status == THINKTHEN_OK && strcmp(argv[1], "single") == 0) {
        thinkthen_question *question = NULL;
        assert(thinkthen_question_new(THINKTHEN_FUNCTION_DECIDE, (const char *)"Ready?", 6,
                                      &question, &error) == THINKTHEN_OK);
        assert(thinkthen_question_set_field(question, (const char *)"/body", 5, &error) == THINKTHEN_OK);
        thinkthen_row row = {.struct_size = sizeof row};
        assert(thinkthen_run_one(client, question, (const char *)"{}", 2,
                                 THINKTHEN_RECORD_JSON, &row, &error) == -THINKTHEN_CODE_RECORD_MISSING);
        thinkthen_question_free(question);
        thinkthen_client_free(client);
        free(request);
        assert(row.private_data == NULL);
        assert(error.code == THINKTHEN_CODE_RECORD_MISSING);
        print_error(&error);
        thinkthen_row_free(&row);
        puts("{\"end\":true}");
        return 0;
    }
    if (status == THINKTHEN_OK) {
        thinkthen_offset offsets = THINKTHEN_OFFSET_UTF8;
        if (strcmp(argv[1], "utf16") == 0) offsets = THINKTHEN_OFFSET_UTF16;
        if (strcmp(argv[1], "points") == 0) offsets = THINKTHEN_OFFSET_CODE_POINTS;
        if (strcmp(argv[1], "invalid-offset") == 0) offsets = UINT32_MAX;
        thinkthen_toolbox *toolbox = NULL;
        thinkthen_question *question = NULL;
        status = thinkthen_toolbox_from_json((const char *)request, strlen(request), &toolbox, &error);
        if (status == THINKTHEN_OK) status = thinkthen_toolbox_select(toolbox, (const char *)"q", 1, &question, &error);
        if (status == THINKTHEN_OK) status = thinkthen_call_open_question(client, question, NULL, offsets, &call, &error);
        thinkthen_toolbox_free(toolbox);
        thinkthen_question_free(question);
    }
    free(request);
    thinkthen_client_free(client);
    if (status < 0) { print_error(&error); return 0; }
    /* After their records and an empty line, cancel and free-held wait for x on stdin. */
    pthread_t canceller;
    int cancel = strcmp(argv[1], "cancel") == 0, started = 0;
    size_t needs = 0;
    for (;;) {
        thinkthen_row row = {.struct_size = sizeof row};
        status = thinkthen_call_next(call, &row, &error);
        if (status == THINKTHEN_NEEDS_INPUT) {
            ++needs;
            char *record = line();
            if (record == NULL || record[0] == '\0') {
                free(record);
                thinkthen_call_end_input(call);
                if (strcmp(argv[1], "free-held") == 0) {
                    assert(getchar() == 'x');
                    thinkthen_call_free(call);
                    puts("{\"freed\":true}");
                    return 0;
                }
                if (cancel) { assert(pthread_create(&canceller, NULL, cancel_on_input, call) == 0); started = 1; }
                continue;
            }
            assert(record[0] == 'T' || record[0] == 'J');
            status = record[0] == 'T'
                ? thinkthen_call_send_text(call, (const char *)record + 1, strlen(record + 1), &error)
                : thinkthen_call_send_json(call, (const char *)record + 1, strlen(record + 1), &error);
            free(record);
            if (status < 0) { print_error(&error); break; }
        } else if (status == THINKTHEN_OK) {
            print_row(&row);
        } else if (status == THINKTHEN_END) {
            printf("{\"end\":true,\"needs\":%zu}\n", needs);
            break;
        } else {
            assert(row.private_data == NULL);
            int32_t terminal_code = error.code;
            print_error(&error);
            /* The call retains its terminal error until it is freed. */
            assert(thinkthen_call_next(call, &row, &error) == status);
            assert(error.code == terminal_code);
            thinkthen_error_free(&error);
            break;
        }
    }
    if (started) assert(pthread_join(canceller, NULL) == 0);
    thinkthen_call_free(call);
    return 0;
}
