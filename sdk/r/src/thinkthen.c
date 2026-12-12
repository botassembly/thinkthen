/* R's door to the shared library's general call: a request as JSON in, each result and every
   error as JSON out. R's own C interface reaches the shared library's general functions. */
#define THINKTHEN_API
#include <thinkthen.h>

#define R_NO_REMAP
#include <R.h>
#include <Rinternals.h>
#include <R_ext/Rdynload.h>
#include <limits.h>

struct outcome {
    int status;
    thinkthen_buffer *result, *error;
};

/* list(status = the library's return number, json = the result or the error, or NULL). */
static SEXP outcome_list(void *data) {
    const struct outcome *value = data;
    SEXP list = PROTECT(Rf_allocVector(VECSXP, 2));
    SEXP names = PROTECT(Rf_allocVector(STRSXP, 2));
    SET_STRING_ELT(names, 0, Rf_mkChar("status"));
    SET_STRING_ELT(names, 1, Rf_mkChar("json"));
    Rf_setAttrib(list, R_NamesSymbol, names);
    SET_VECTOR_ELT(list, 0, Rf_ScalarInteger(value->status));
    const thinkthen_buffer *json = value->status < 0 ? value->error : value->result;
    if (json->data) {
        if (json->len > INT_MAX) Rf_error("the library's text is longer than an R string can hold");
        SEXP chars = PROTECT(Rf_mkCharLenCE((const char *)json->data, (int)json->len, CE_UTF8));
        SET_VECTOR_ELT(list, 1, Rf_ScalarString(chars));
        UNPROTECT(1);
    }
    UNPROTECT(2);
    return list;
}

/* Runs whether the list was made or R jumped out of making it, so the buffers never leak. */
static void outcome_free(void *data, Rboolean jump) {
    const struct outcome *value = data;
    (void)jump;
    thinkthen_buffer_free(value->result);
    thinkthen_buffer_free(value->error);
}

static SEXP outcome(int status, thinkthen_buffer *result, thinkthen_buffer *error) {
    struct outcome value = {status, result, error};
    SEXP token = PROTECT(R_MakeUnwindCont());
    SEXP list = R_UnwindProtect(outcome_list, &value, outcome_free, &value, token);
    UNPROTECT(1);
    return list;
}

static const char *utf8(SEXP value) {
    if (TYPEOF(value) != STRSXP || XLENGTH(value) != 1 || STRING_ELT(value, 0) == NA_STRING)
        Rf_error("expected one string");
    return Rf_translateCharUTF8(STRING_ELT(value, 0));
}

static void client_free(SEXP pointer) {
    thinkthen_client_free(R_ExternalPtrAddr(pointer));
    R_ClearExternalPtr(pointer);
}

static void call_free(SEXP pointer) {
    thinkthen_general_free(R_ExternalPtrAddr(pointer));
    R_ClearExternalPtr(pointer);
}

static SEXP handle(void *address, R_CFinalizer_t finalizer) {
    SEXP pointer = PROTECT(R_MakeExternalPtr(address, R_NilValue, R_NilValue));
    R_RegisterCFinalizerEx(pointer, finalizer, TRUE);
    UNPROTECT(1);
    return pointer;
}

static SEXP client_open(SEXP options) {
    thinkthen_client *client = NULL;
    thinkthen_buffer none = {0}, error = {0};
    int status = thinkthen_general_client_open(utf8(options), THINKTHEN_NUL_TERMINATED, &client, &error);
    SEXP result = PROTECT(outcome(status, &none, &error));
    if (status == THINKTHEN_OK) SET_VECTOR_ELT(result, 1, handle(client, client_free));
    UNPROTECT(1);
    return result;
}

static SEXP client_close(SEXP pointer) {
    client_free(pointer);
    return R_NilValue;
}

static SEXP general_open(SEXP client, SEXP request) {
    thinkthen_general *call = NULL;
    thinkthen_buffer none = {0}, error = {0};
    const thinkthen_client *owner = Rf_isNull(client) ? NULL : R_ExternalPtrAddr(client);
    int status = thinkthen_general_open(owner, utf8(request), THINKTHEN_NUL_TERMINATED, &call, &error);
    SEXP result = PROTECT(outcome(status, &none, &error));
    if (status == THINKTHEN_OK) SET_VECTOR_ELT(result, 1, handle(call, call_free));
    UNPROTECT(1);
    return result;
}

static void check_interrupt(void *unused) {
    (void)unused;
    R_CheckUserInterrupt();
}

/* The next result. R's thread waits 20 ms at a time and looks for an interrupt between waits;
   an interrupt cancels the call, and the read then ends with the core's cancelled error. */
static SEXP general_next(SEXP pointer) {
    thinkthen_general *call = R_ExternalPtrAddr(pointer);
    thinkthen_buffer result = {0}, error = {0};
    int status;
    while ((status = thinkthen_general_next_within(call, 20, &result, &error)) == THINKTHEN_PENDING) {
        if (!R_ToplevelExec(check_interrupt, NULL)) thinkthen_general_cancel(call);
    }
    return outcome(status, &result, &error);
}

/* Send one record as JSON text; NA is a value R cannot write, which fails in its own row. */
static SEXP general_send(SEXP pointer, SEXP record) {
    static const char not_utf8[] = "\xff";
    thinkthen_buffer none = {0}, error = {0};
    int status = STRING_ELT(record, 0) == NA_STRING
        ? thinkthen_general_send(R_ExternalPtrAddr(pointer), not_utf8, 1, &error)
        : thinkthen_general_send(R_ExternalPtrAddr(pointer), utf8(record), THINKTHEN_NUL_TERMINATED, &error);
    return outcome(status, &none, &error);
}

static SEXP general_end_input(SEXP pointer) {
    thinkthen_general_end_input(R_ExternalPtrAddr(pointer));
    return R_NilValue;
}

static SEXP general_close(SEXP pointer) {
    call_free(pointer);
    return R_NilValue;
}

/* The error R raises itself, worded by the library. */
static SEXP layer_error(SEXP request) {
    thinkthen_buffer none = {0}, error = {0};
    int status = thinkthen_general_error(utf8(request), THINKTHEN_NUL_TERMINATED, &error);
    return outcome(status, &none, &error);
}

/* A result row's text as the library prints it, from the row's JSON. */
static SEXP row_string(SEXP row) {
    thinkthen_buffer out = {0}, error = {0};
    int status = thinkthen_general_row_string(utf8(row), THINKTHEN_NUL_TERMINATED, &out, &error);
    return outcome(status, &out, &error);
}

/* Through void (*)(void), the cast compilers accept between function types. */
#define ROUTINE(name, function, arguments) {name, (DL_FUNC)(void (*)(void))&function, arguments}

static const R_CallMethodDef methods[] = {
    ROUTINE("tt_client_open", client_open, 1),
    ROUTINE("tt_client_close", client_close, 1),
    ROUTINE("tt_general_open", general_open, 2),
    ROUTINE("tt_general_next", general_next, 1),
    ROUTINE("tt_general_send", general_send, 2),
    ROUTINE("tt_general_end_input", general_end_input, 1),
    ROUTINE("tt_general_close", general_close, 1),
    ROUTINE("tt_layer_error", layer_error, 1),
    ROUTINE("tt_row_string", row_string, 1),
    {NULL, NULL, 0}};

void R_init_thinkthen(DllInfo *dll) {
    R_registerRoutines(dll, NULL, methods, NULL, NULL);
    R_useDynamicSymbols(dll, FALSE);
    R_forceSymbols(dll, TRUE);
}
