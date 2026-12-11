/* Public serialized C boundaries retain the library's diagnostic. */
static void admission_error(const thinkthen_error *error) {
    puts(thinkthen_code_name(error->code));
    assert(fwrite(error->message.data, 1, error->message.len, stdout) == error->message.len);
    putchar('\n');
}

static void admission(const char *boundary, const char *json) {
    const char *data = json;
    const size_t size = strlen(json);
    thinkthen_error error = {.struct_size = sizeof error};
    int32_t status = THINKTHEN_OK;
    if (strcmp(boundary, "settings") == 0) {
        thinkthen_settings *settings = NULL;
        status = thinkthen_settings_from_json(data, size, &settings, &error);
        assert(settings == NULL);
        thinkthen_settings_free(settings);
    } else if (strcmp(boundary, "toolbox") == 0) {
        thinkthen_toolbox *toolbox = NULL;
        status = thinkthen_toolbox_from_json(data, size, &toolbox, &error);
        assert(toolbox == NULL);
        thinkthen_toolbox_free(toolbox);
    } else {
        /* A general request's refusal is JSON, printed as one line for the caller to read. */
        assert(strcmp(boundary, "request") == 0);
        thinkthen_client *client = NULL;
        thinkthen_general *call = NULL;
        thinkthen_buffer refusal = {0};
        const char options[] = "{\"language\":\"c\",\"offsets\":\"utf8\",\"settings\":{\"backend\":\"stub\"}}";
        assert(thinkthen_general_client_open(options, sizeof options - 1, &client, &refusal) == THINKTHEN_OK);
        status = thinkthen_general_open(client, data, size, &call, &refusal);
        assert(status < 0 && call == NULL);
        assert(fwrite(refusal.data, 1, refusal.len, stdout) == refusal.len);
        putchar('\n');
        thinkthen_buffer_free(&refusal);
        thinkthen_client_free(client);
        return;
    }
    assert(status < 0);
    admission_error(&error);
    thinkthen_error_free(&error);
}

/* Shared driver protocol: select NAME as FUNCTION from saved JSON, with the caller's
   words when given, and print the refusal's code and message. */
static void toolbox_select(int argc, char **argv) {
    thinkthen_error error = {.struct_size = sizeof error};
    thinkthen_toolbox *toolbox = NULL;
    thinkthen_question *question = NULL;
    assert(thinkthen_toolbox_from_json(argv[2], THINKTHEN_NUL_TERMINATED, &toolbox, &error) == THINKTHEN_OK);
    thinkthen_function function = THINKTHEN_FUNCTION_DECIDE;
    if (strcmp(argv[4], "choose") == 0) function = THINKTHEN_FUNCTION_CHOOSE;
    else assert(strcmp(argv[4], "decide") == 0);
    int32_t status = thinkthen_toolbox_select_as(toolbox, argv[3], THINKTHEN_NUL_TERMINATED, function, &question, &error);
    if (status == THINKTHEN_OK) {
        assert(argc > 5);
        status = thinkthen_question_expect_choices(question, (const char *const *)(argv + 5), (size_t)(argc - 5), &error);
    }
    assert(status < 0 && -status == error.code);
    admission_error(&error);
    thinkthen_question_free(question);
    thinkthen_toolbox_free(toolbox);
    thinkthen_error_free(&error);
}
