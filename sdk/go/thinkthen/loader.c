#include "loader.h"
#ifdef _WIN32
#include <windows.h>
#include <stdio.h>
#include <stdlib.h>
#else
#include <dlfcn.h>
#endif
/* Every library function Go looks up, by its full name. */
#define SYMBOLS(X) X(thinkthen_general_client_open) X(thinkthen_client_free) X(thinkthen_general_open) \
    X(thinkthen_general_send) X(thinkthen_general_end_input) X(thinkthen_general_next) X(thinkthen_general_cancel) \
    X(thinkthen_general_free) X(thinkthen_general_error) X(thinkthen_buffer_free) X(thinkthen_general_settled) \
    X(thinkthen_general_row_string)
#define DECLARE(name) static __typeof__(&name) p_##name;
SYMBOLS(DECLARE)
static __typeof__(&thinkthen_abi_version) p_thinkthen_abi_version;
static __typeof__(&thinkthen_abi_compatible) p_thinkthen_abi_compatible;
/* Whether the library failed to open, as opposed to opening with the wrong interface. */
static int load_failed;
int tt_load_failed(void) { return load_failed; }
#ifdef _WIN32
/* The system's reason, as UTF-8. The Go caller holds its load lock. */
static const char *system_error(DWORD code) {
    static char text[1024];
    wchar_t reason[256];
    DWORD length = FormatMessageW(FORMAT_MESSAGE_FROM_SYSTEM | FORMAT_MESSAGE_IGNORE_INSERTS | FORMAT_MESSAGE_MAX_WIDTH_MASK, NULL, code, 0, reason, 256, NULL);
    while (length && reason[length - 1] == L' ') length--;
    int used = snprintf(text, sizeof text, "system error %lu", (unsigned long)code);
    if (length) {
        used += snprintf(text + used, sizeof text - (size_t)used, ": ");
        text[used + WideCharToMultiByte(CP_UTF8, 0, reason, (int)length, text + used, (int)sizeof text - used - 1, NULL, NULL)] = 0;
    }
    return text;
}
#endif
const char *tt_load(const char *path, uint32_t required) {
    load_failed = 0;
#ifdef _WIN32
    if (!path) return THINKTHEN_ABI_ERROR_MESSAGE;
    int count = MultiByteToWideChar(CP_UTF8, MB_ERR_INVALID_CHARS, path, -1, NULL, 0);
    if (!count) return "Invalid native library path";
    wchar_t *wide = malloc((size_t)count * sizeof(*wide));
    if (!wide) return "Cannot allocate native library path";
    MultiByteToWideChar(CP_UTF8, MB_ERR_INVALID_CHARS, path, -1, wide, count);
    HMODULE handle = LoadLibraryExW(wide, NULL, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32);
    DWORD failure = handle ? 0 : GetLastError();
    free(wide);
    if (!handle) { load_failed = 1; return system_error(failure); }
#define CLOSE() FreeLibrary(handle)
#define LOAD(name) p_##name = (__typeof__(p_##name))GetProcAddress(handle, #name); if (!p_##name) { CLOSE(); return THINKTHEN_ABI_ERROR_MESSAGE; }
#else
    void *handle = dlopen(path, RTLD_NOW | RTLD_LOCAL);
    if (!handle) { load_failed = 1; return dlerror(); }
#define CLOSE() dlclose(handle)
#define LOAD(name) p_##name = (__typeof__(p_##name))dlsym(handle, #name); if (!p_##name) { CLOSE(); return THINKTHEN_ABI_ERROR_MESSAGE; }
#endif
    LOAD(thinkthen_abi_version)
    LOAD(thinkthen_abi_compatible)
    if (!p_thinkthen_abi_compatible(required, p_thinkthen_abi_version())) { CLOSE(); return THINKTHEN_ABI_ERROR_MESSAGE; }
    SYMBOLS(LOAD)
    return NULL;
}
int32_t tt_client_open(const char *o, size_t l, thinkthen_client **out, thinkthen_buffer *e) { return p_thinkthen_general_client_open(o, l, out, e); }
void tt_client_free(thinkthen_client *c) { p_thinkthen_client_free(c); }
int32_t tt_open(const thinkthen_client *c, const char *r, size_t l, thinkthen_general **out, thinkthen_buffer *e) { return p_thinkthen_general_open(c, r, l, out, e); }
int32_t tt_send(thinkthen_general *c, const char *r, size_t l, thinkthen_buffer *e) { return p_thinkthen_general_send(c, r, l, e); }
void tt_end_input(thinkthen_general *c) { p_thinkthen_general_end_input(c); }
uint64_t tt_settled(const thinkthen_general *c) { return p_thinkthen_general_settled(c); }
int32_t tt_row_string(const char *r, size_t l, thinkthen_buffer *out, thinkthen_buffer *e) { return p_thinkthen_general_row_string(r, l, out, e); }
int32_t tt_next(thinkthen_general *c, thinkthen_buffer *r, thinkthen_buffer *e) { return p_thinkthen_general_next(c, r, e); }
void tt_cancel(const thinkthen_general *c) { p_thinkthen_general_cancel(c); }
void tt_free(thinkthen_general *c) { p_thinkthen_general_free(c); }
int32_t tt_error(const char *r, size_t l, thinkthen_buffer *e) { return p_thinkthen_general_error(r, l, e); }
void tt_buffer_free(thinkthen_buffer *b) { p_thinkthen_buffer_free(b); }
