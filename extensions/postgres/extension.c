#include "pg_internal.h"
#include "miscadmin.h"
#include "utils/builtins.h"

static uint8_t interrupted(void *context)
{
    (void)context;
    return QueryCancelPending || ProcDiePending;
}

/* An owner whose engine handles are freed when its invocation context goes, even on error. */
static TtOwner *invocation_owner(MemoryContext *invocation)
{
    TtOwner *owner;
    *invocation = AllocSetContextCreate(CurrentMemoryContext, "ThinkThen invocation", ALLOCSET_DEFAULT_SIZES);
    owner = MemoryContextAllocZero(*invocation, sizeof(*owner));
    owner->row.struct_size = sizeof(owner->row);
    owner->error.struct_size = sizeof(owner->error);
    owner->cleanup.func = tt_release;
    owner->cleanup.arg = owner;
    MemoryContextRegisterResetCallback(*invocation, &owner->cleanup);
    return owner;
}

static Datum run_function(FunctionCallInfo fcinfo, thinkthen_function function, bool dynamic_choose)
{
    ReturnSetInfo *result = (ReturnSetInfo *)fcinfo->resultinfo;
    MemoryContext invocation;
    MemoryContext fetch_context;
    MemoryContext row_context;
    MemoryContext previous;
    TtOwner *owner;
    uint32 kind;
    int code;
    int last = PG_NARGS();
    tt_forbid_reentrant();
    if (PG_ARGISNULL(0) || PG_ARGISNULL(last - 3) || PG_ARGISNULL(last - 2))
        ereport(ERROR, (errcode(ERRCODE_NULL_VALUE_NOT_ALLOWED), errmsg("source_sql, params and record_column cannot be SQL NULL")));
    InitMaterializedSRF(fcinfo, MAT_SRF_USE_EXPECTED_DESC);
    owner = invocation_owner(&invocation);
    owner->function = function;
    previous = MemoryContextSwitchTo(invocation);
    fetch_context = AllocSetContextCreate(invocation, "ThinkThen source chunk", ALLOCSET_DEFAULT_SIZES);
    row_context = AllocSetContextCreate(invocation, "ThinkThen output row", ALLOCSET_DEFAULT_SIZES);
    PG_TRY();
    {
        thinkthen_client *client;
        thinkthen_text name = {NULL, 0};
        const char *choices_column = (dynamic_choose && !PG_ARGISNULL(last - 5))
            ? NameStr(*PG_GETARG_NAME(last - 5))
            : NULL;
        tt_question(owner, fcinfo, choices_column != NULL);
        tt_rows(owner, result->setDesc);
        if (owner->function == THINKTHEN_FUNCTION_ANNOTATE) {
            int column;
            thinkthen_text *names = palloc(sizeof(*names) * result->setDesc->natts);
            for (column = 0; column < result->setDesc->natts; column++) {
                names[column].data = NameStr(TupleDescAttr(result->setDesc, column)->attname);
                names[column].len = strlen(names[column].data);
            }
            TT_BRIDGE(code = thinkthen_question_validate_table_columns(owner->question,
                names, result->setDesc->natts, NULL, 0, &owner->error));
            tt_check(owner, code);
        }
        if (SPI_connect() != SPI_OK_CONNECT)
            elog(ERROR, "cannot open source SPI scope");
        owner->spi_connected = true;
        owner->source = tt_source(owner, PG_GETARG_TEXT_PP(0), PG_GETARG_JSONB_P(last - 3),
            NameStr(*PG_GETARG_NAME(last - 2)), PG_ARGISNULL(last - 1) ? NULL : NameStr(*PG_GETARG_NAME(last - 1)),
            choices_column, &kind);
        client = tt_client(owner);
        if (!PG_ARGISNULL(last - 4)) {
            text *value = PG_GETARG_TEXT_PP(last - 4);
            size_t length;
            name.data = tt_utf8(VARDATA_ANY(value), VARSIZE_ANY_EXHDR(value), &length);
            name.len = length;
        }
        TT_BRIDGE(code = thinkthen_sql_call_open_question(client, owner->question,
            PG_ARGISNULL(last - 4) ? NULL : &name, &owner->call, &owner->error));
        tt_check(owner, code);
        /* PostgreSQL text cannot hold a zero byte, so such a row fails on its own. */
        TT_BRIDGE(code = thinkthen_sql_call_refuse_zero_bytes(owner->call, 1, &owner->error));
        tt_check(owner, code);
        TT_BRIDGE(code = thinkthen_sql_call_set_raise_if_failed(owner->call, owner->raise_if_failed, &owner->error));
        tt_check(owner, code);
        for (;;) {
            CHECK_FOR_INTERRUPTS();
            TT_BRIDGE(code = thinkthen_sql_call_poll(owner->call, 20, interrupted, NULL, &owner->row, &owner->error));
            CHECK_FOR_INTERRUPTS();
            tt_check(owner, code);
            if (code == THINKTHEN_END)
                break;
            if (code == THINKTHEN_NEEDS_INPUT)
                tt_fetch(owner, kind, fetch_context);
            else if (code == THINKTHEN_OK) {
                MemoryContext output_previous = MemoryContextSwitchTo(row_context);
                tt_emit(owner, result);
                MemoryContextSwitchTo(output_previous);
                MemoryContextReset(row_context);
            }
        }
        SPI_cursor_close(owner->source);
        owner->source = NULL;
        if (SPI_finish() != SPI_OK_FINISH)
            elog(ERROR, "cannot close source SPI scope");
        owner->spi_connected = false;
        tt_release(owner);
    }
    PG_CATCH();
    {
        MemoryContextSwitchTo(previous);
        tt_release(owner);
        if (owner->source != NULL) {
            SPI_cursor_close(owner->source);
            owner->source = NULL;
        }
        if (owner->spi_connected)
            (void)SPI_finish(); /* Preserve the original PostgreSQL error. */
        /* SPI_finish restores the invocation context saved by SPI_connect. */
        MemoryContextSwitchTo(previous);
        MemoryContextDelete(invocation);
        PG_RE_THROW();
    }
    PG_END_TRY();
    MemoryContextSwitchTo(previous);
    MemoryContextDelete(invocation);
    return (Datum)0;
}

/* The C library's own one-call functions use thinkthen_<function>, so these symbols say pg. */
#define TT_FUNCTION(name, id) \
    PG_FUNCTION_INFO_V1(thinkthen_pg_##name); \
    PGDLLEXPORT Datum thinkthen_pg_##name(PG_FUNCTION_ARGS); \
    Datum thinkthen_pg_##name(PG_FUNCTION_ARGS) { return run_function(fcinfo, THINKTHEN_FUNCTION_##id, false); }
TT_FUNCTION(decide, DECIDE)
TT_FUNCTION(choose, CHOOSE)
TT_FUNCTION(tag, TAG)
TT_FUNCTION(score, SCORE)
TT_FUNCTION(filter, FILTER)
TT_FUNCTION(rank, RANK)
TT_FUNCTION(find, FIND)
TT_FUNCTION(annotate, ANNOTATE)
TT_FUNCTION(recognize, RECOGNIZE)
TT_FUNCTION(relate, RELATE)

PG_FUNCTION_INFO_V1(thinkthen_pg_choose_dynamic);
PGDLLEXPORT Datum thinkthen_pg_choose_dynamic(PG_FUNCTION_ARGS);
Datum thinkthen_pg_choose_dynamic(PG_FUNCTION_ARGS)
{
    return run_function(fcinfo, THINKTHEN_FUNCTION_CHOOSE, true);
}

/* thinkthen.run runs one operator-locked Tier 1 routine under invoker security. */
PG_FUNCTION_INFO_V1(thinkthen_pg_run);
PGDLLEXPORT Datum thinkthen_pg_run(PG_FUNCTION_ARGS);
Datum thinkthen_pg_run(PG_FUNCTION_ARGS)
{
    ReturnSetInfo *result = (ReturnSetInfo *)fcinfo->resultinfo;
    MemoryContext invocation;
    MemoryContext fetch_context;
    MemoryContext row_context;
    MemoryContext previous;
    TtOwner *owner;
    uint32 kind;
    int code;
    tt_forbid_reentrant();
    if (PG_ARGISNULL(0) || PG_ARGISNULL(1) || PG_ARGISNULL(2) || PG_ARGISNULL(3))
        ereport(ERROR, (errcode(ERRCODE_NULL_VALUE_NOT_ALLOWED),
            errmsg("source_sql, routine_id, params and record_column cannot be SQL NULL")));
    InitMaterializedSRF(fcinfo, MAT_SRF_USE_EXPECTED_DESC);
    owner = invocation_owner(&invocation);
    previous = MemoryContextSwitchTo(invocation);
    fetch_context = AllocSetContextCreate(invocation, "ThinkThen source chunk", ALLOCSET_DEFAULT_SIZES);
    row_context = AllocSetContextCreate(invocation, "ThinkThen output row", ALLOCSET_DEFAULT_SIZES);
    PG_TRY();
    {
        thinkthen_client *client;
        const char *dir = tt_routines_dir();
        char *dir_utf8 = NULL;
        size_t dir_len = 0;
        text *id_arg = PG_GETARG_TEXT_PP(1);
        size_t id_len = 0;
        char *id_utf8 = tt_utf8(VARDATA_ANY(id_arg), VARSIZE_ANY_EXHDR(id_arg), &id_len);
        thinkthen_sql_cell distinct_cell = {.kind = THINKTHEN_SQL_NULL};
        bool has_distinct = false;
        int64 max_asks = 0;
        bool raise_if_failed = !PG_ARGISNULL(7) && PG_GETARG_BOOL(7);
        if (dir != NULL) {
            dir_utf8 = tt_utf8(dir, strlen(dir), &dir_len);
        }
        TT_BRIDGE(code = thinkthen_sql_routine_open(dir_utf8, dir_len, id_utf8, id_len, &owner->routine, &owner->error));
        tt_check(owner, code);
        if (!PG_ARGISNULL(5)) {
            text *d = PG_GETARG_TEXT_PP(5);
            size_t d_len = 0;
            char *d_utf8 = tt_utf8(VARDATA_ANY(d), VARSIZE_ANY_EXHDR(d), &d_len);
            distinct_cell.kind = THINKTHEN_SQL_TEXT;
            distinct_cell.text.data = d_utf8;
            distinct_cell.text.len = d_len;
            has_distinct = true;
        }
        if (!PG_ARGISNULL(6)) {
            max_asks = PG_GETARG_INT64(6);
            if (max_asks <= 0)
                tt_raise(THINKTHEN_CODE_USAGE_ARGUMENT, "max_asks_per_record must be a positive integer");
        }
        tt_rows(owner, result->setDesc);
        if (SPI_connect() != SPI_OK_CONNECT)
            elog(ERROR, "cannot open source SPI scope");
        owner->spi_connected = true;
        owner->source = tt_source(owner, PG_GETARG_TEXT_PP(0), PG_GETARG_JSONB_P(2),
            NameStr(*PG_GETARG_NAME(3)), PG_ARGISNULL(4) ? NULL : NameStr(*PG_GETARG_NAME(4)),
            NULL, &kind);
        client = tt_client(owner);
        TT_BRIDGE(code = thinkthen_sql_call_open_routine(client, owner->routine,
            has_distinct ? &distinct_cell : NULL, max_asks, &owner->call, &owner->error));
        tt_check(owner, code);
        TT_BRIDGE(code = thinkthen_sql_call_refuse_zero_bytes(owner->call, 1, &owner->error));
        tt_check(owner, code);
        TT_BRIDGE(code = thinkthen_sql_call_set_raise_if_failed(owner->call, raise_if_failed, &owner->error));
        tt_check(owner, code);
        for (;;) {
            CHECK_FOR_INTERRUPTS();
            TT_BRIDGE(code = thinkthen_sql_call_poll(owner->call, 20, interrupted, NULL, &owner->row, &owner->error));
            CHECK_FOR_INTERRUPTS();
            tt_check(owner, code);
            if (code == THINKTHEN_END)
                break;
            if (code == THINKTHEN_NEEDS_INPUT)
                tt_fetch(owner, kind, fetch_context);
            else if (code == THINKTHEN_OK) {
                MemoryContext output_previous = MemoryContextSwitchTo(row_context);
                tt_emit(owner, result);
                MemoryContextSwitchTo(output_previous);
                MemoryContextReset(row_context);
            }
        }
        SPI_cursor_close(owner->source);
        owner->source = NULL;
        if (SPI_finish() != SPI_OK_FINISH)
            elog(ERROR, "cannot close source SPI scope");
        owner->spi_connected = false;
        tt_release(owner);
    }
    PG_CATCH();
    {
        MemoryContextSwitchTo(previous);
        tt_release(owner);
        if (owner->source != NULL) {
            SPI_cursor_close(owner->source);
            owner->source = NULL;
        }
        if (owner->spi_connected)
            (void)SPI_finish();
        MemoryContextSwitchTo(previous);
        MemoryContextDelete(invocation);
        PG_RE_THROW();
    }
    PG_END_TRY();
    MemoryContextSwitchTo(previous);
    MemoryContextDelete(invocation);
    return (Datum)0;
}

/* thinkthen.call runs one general request and gives each result as jsonb. */
PG_FUNCTION_INFO_V1(thinkthen_pg_call);
PGDLLEXPORT Datum thinkthen_pg_call(PG_FUNCTION_ARGS);
Datum thinkthen_pg_call(PG_FUNCTION_ARGS)
{
    ReturnSetInfo *result = (ReturnSetInfo *)fcinfo->resultinfo;
    MemoryContext invocation;
    MemoryContext row_context;
    MemoryContext previous;
    TtOwner *owner;
    thinkthen_client *client;
    char *request;
    size_t length;
    int code;
    tt_forbid_reentrant();
    if (PG_ARGISNULL(0))
        ereport(ERROR, (errcode(ERRCODE_NULL_VALUE_NOT_ALLOWED), errmsg("request cannot be SQL NULL")));
    InitMaterializedSRF(fcinfo, MAT_SRF_USE_EXPECTED_DESC);
    owner = invocation_owner(&invocation);
    previous = MemoryContextSwitchTo(invocation);
    /* Each result's text and jsonb live only until the tuplestore has copied them. */
    row_context = AllocSetContextCreate(invocation, "ThinkThen output row", ALLOCSET_DEFAULT_SIZES);
    request = JsonbToCString(NULL, &PG_GETARG_JSONB_P(0)->root, 0);
    request = tt_utf8(request, strlen(request), &length);
    client = tt_client(owner);
    TT_BRIDGE(code = thinkthen_sql_call_open_json(client, request, length, &owner->call, &owner->error));
    tt_check(owner, code);
    TT_BRIDGE(code = thinkthen_sql_call_refuse_zero_bytes(owner->call, 1, &owner->error));
    tt_check(owner, code);
    for (;;) {
        CHECK_FOR_INTERRUPTS();
        TT_BRIDGE(code = thinkthen_sql_call_poll_json(owner->call, 20, interrupted, NULL, &owner->result, &owner->error));
        CHECK_FOR_INTERRUPTS();
        tt_check(owner, code);
        if (code == THINKTHEN_END)
            break;
        if (code == THINKTHEN_NEEDS_INPUT)
            TT_BRIDGE(thinkthen_sql_call_end_input(owner->call));
        else if (code == THINKTHEN_OK) {
            MemoryContext output_previous = MemoryContextSwitchTo(row_context);
            text *json = tt_server_text((const char *)owner->result.data, owner->result.len);
            Datum value = DirectFunctionCall1(jsonb_in, CStringGetDatum(text_to_cstring(json)));
            bool null = false;
            TT_BRIDGE(thinkthen_buffer_free(&owner->result));
            tuplestore_putvalues(result->setResult, result->setDesc, &value, &null);
            MemoryContextSwitchTo(output_previous);
            MemoryContextReset(row_context);
        }
    }
    MemoryContextSwitchTo(previous);
    MemoryContextDelete(invocation);
    return (Datum)0;
}
