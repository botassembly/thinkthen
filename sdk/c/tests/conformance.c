/* Raw canonical fixture transport through the installed C header's general call. */
#include <thinkthen.h>
#ifdef NDEBUG
#undef NDEBUG
#endif
#include <assert.h>
#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "stress.h"

static void print(thinkthen_buffer *buffer) {
    assert(fwrite(buffer->data, 1, buffer->len, stdout) == buffer->len);
    thinkthen_buffer_free(buffer);
}

/* Prints {"rows": [each row's JSON], "error": the error's JSON when the call fails}. */
int main(int argc, char **argv) {
    if (argc > 1 && strncmp(argv[1], "stress", 6) == 0) return stress_main(argc, argv);
    assert(argc == 3 || (argc == 4 && strcmp(argv[3], "cancelled") == 0));
    assert(thinkthen_abi_compatible(THINKTHEN_ABI_VERSION, thinkthen_abi_version()));
    /* The case's request and settings, each with the member the general call adds. */
    assert(argv[1][0] == '{' && argv[1][1] != '}');
    static const char prefix[] = "{\"language\":\"c\",\"offsets\":\"code_points\",\"settings\":";
    const size_t request_len = strlen(argv[1]) + 32, options_len = strlen(argv[2]) + sizeof prefix + 1;
    char *request = malloc(request_len), *options = malloc(options_len);
    assert(request != NULL && options != NULL);
    snprintf(request, request_len, "{\"operation\":\"ask\",%s", argv[1] + 1);
    assert((size_t)snprintf(options, options_len, "%s%s}", prefix, argv[2]) < options_len);
    thinkthen_client *client = NULL;
    thinkthen_general *call = NULL;
    thinkthen_buffer result = {0}, error = {0};
    int32_t status = thinkthen_general_client_open(options, THINKTHEN_NUL_TERMINATED, &client, &error);
    if (status == THINKTHEN_OK) status = thinkthen_general_open(client, request, THINKTHEN_NUL_TERMINATED, &call, &error);
    thinkthen_client_free(client);
    free(request);
    free(options);
    /* Initial records are copied by the engine; closing adds no extra record. */
    if (status == THINKTHEN_OK) {
        if (argc == 4) thinkthen_general_cancel(call);
        thinkthen_general_end_input(call);
    }
    printf("{\"rows\":[");
    for (size_t count = 0; status == THINKTHEN_OK;) {
        status = thinkthen_general_next(call, &result, &error);
        if (status != THINKTHEN_OK) break;
        if (count++) putchar(',');
        print(&result);
    }
    printf("]");
    if (status < 0) {
        printf(",\"error\":");
        print(&error);
    } else assert(status == THINKTHEN_END);
    puts("}");
    thinkthen_buffer_free(&error);
    thinkthen_general_free(call);
    return 0;
}
