/* macOS test shim: forward the real ABI and count outstanding native owners. */
#include "thinkthen.h"
#include <dlfcn.h>
#include <stdatomic.h>
#include <stdio.h>
#include <stdlib.h>

static _Atomic int owners;
static void *engine;
__attribute__((constructor)) static void load_engine(void) {
    engine = dlopen(getenv("THINKTHEN_TEST_ENGINE"), RTLD_NOW | RTLD_LOCAL);
    if (!engine) { fputs(dlerror(), stderr); abort(); }
}
static void *symbol(const char *name) {
    void *result = dlsym(engine, name);
    if (!result) { fputs(dlerror(), stderr); abort(); }
    return result;
}
int thinkthen_test_live_handles(void) { return atomic_load(&owners); }
#define OPENED(result, out) do { if (result == 0 && *(out)) atomic_fetch_add(&owners, 1); } while (0)
int32_t thinkthen_general_client_open(const char *options, size_t len, struct thinkthen_client **out,
                                      struct thinkthen_buffer *error) {
    int32_t (*real)(const char *, size_t, struct thinkthen_client **, struct thinkthen_buffer *) =
        symbol("thinkthen_general_client_open");
    int32_t result = real(options, len, out, error);
    OPENED(result, out);
    return result;
}
int32_t thinkthen_general_open(const struct thinkthen_client *client, const char *request, size_t len,
                               struct thinkthen_general **out, struct thinkthen_buffer *error) {
    int32_t (*real)(const struct thinkthen_client *, const char *, size_t, struct thinkthen_general **,
                    struct thinkthen_buffer *) = symbol("thinkthen_general_open");
    int32_t result = real(client, request, len, out, error);
    OPENED(result, out);
    return result;
}
#define FREE(name, type) \
    void name(struct type *value) { \
        void (*real)(struct type *) = symbol(#name); \
        real(value); if (value) atomic_fetch_sub(&owners, 1); \
    }
FREE(thinkthen_client_free, thinkthen_client)
FREE(thinkthen_general_free, thinkthen_general)
