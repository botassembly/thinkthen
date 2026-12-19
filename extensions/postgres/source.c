#include "pg_internal.h"
#include "source_limits.h"
#include "catalog/pg_type_d.h"
#include "miscadmin.h"
#include "utils/builtins.h"
#include "utils/fmgroids.h"
#include "utils/portal.h"
#include "utils/json.h"
#include "utils/lsyscache.h"
#include "nodes/miscnodes.h"
#include "nodes/plannodes.h"

/* Validate that text holds one complete JSON value via PostgreSQL's soft-error parser. */
static bool is_valid_json_text(char *raw)
{
    FmgrInfo flinfo;
    ErrorSaveContext escontext = { .type = T_ErrorSaveContext };
    Datum parsed;
    fmgr_info(F_JSON_IN, &flinfo);
    return InputFunctionCallSafe(&flinfo, raw, InvalidOid, -1, (Node *)&escontext, &parsed)
        && !escontext.error_occurred;
}

/* Per-backend recursion depth while preparing or fetching source_sql (S10). */
static int tt_source_depth = 0;

void tt_forbid_reentrant(void)
{
    if (tt_source_depth > 0)
        tt_raise(THINKTHEN_CODE_USAGE_NOT_ALLOWED,
            "nested thinkthen_* calls inside source_sql are not allowed");
}

ParamListInfo tt_parameters(Jsonb *parameters)
{
    Oid type = JSONBOID;
    Datum value = PointerGetDatum(parameters);
    ParamListInfo bindings;
    uint64 index;
    int result;
    if (!JB_ROOT_IS_ARRAY(parameters))
        ereport(ERROR, (errcode(ERRCODE_INVALID_PARAMETER_VALUE), errmsg("params must be a JSON array")));
    result = SPI_execute_with_args(
        "SELECT value OPERATOR(pg_catalog.#>>) '{}' AS value, pg_catalog.jsonb_typeof(value) AS type "
        "FROM pg_catalog.jsonb_array_elements($1) AS parameter(value)",
        1, &type, &value, NULL, true, 0);
    if (result != SPI_OK_SELECT)
        elog(ERROR, "cannot read source parameters: SPI result %d", result);
    bindings = makeParamList(SPI_processed);
    for (index = 0; index < SPI_processed; index++) {
        HeapTuple tuple = SPI_tuptable->vals[index];
        TupleDesc description = SPI_tuptable->tupdesc;
        char *kind = SPI_getvalue(tuple, description, 2);
        char *contents = SPI_getvalue(tuple, description, 1);
        ParamExternData *binding = &bindings->params[index];
        binding->pflags = PARAM_FLAG_CONST;
        binding->isnull = strcmp(kind, "null") == 0;
        if (strcmp(kind, "string") == 0 || binding->isnull) {
            binding->ptype = TEXTOID;
            if (!binding->isnull)
                binding->value = CStringGetTextDatum(contents);
        } else if (strcmp(kind, "boolean") == 0) {
            binding->ptype = BOOLOID;
            binding->value = BoolGetDatum(strcmp(contents, "true") == 0);
        } else if (strcmp(kind, "number") == 0) {
            binding->ptype = NUMERICOID;
            binding->value = DirectFunctionCall3(numeric_in, CStringGetDatum(contents),
                ObjectIdGetDatum(InvalidOid), Int32GetDatum(-1));
        } else {
            ereport(ERROR, (errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg("source parameters must be JSON strings, numbers, booleans or null")));
        }
    }
    SPI_freetuptable(SPI_tuptable);
    return bindings;
}

Portal tt_source(TtOwner *owner, text *sql, Jsonb *parameters, const char *record_column, const char *id_column, const char *choices_column, uint32 *kind)
{
    SPIParseOpenOptions options = {0};
    Portal source = NULL;
    Oid column_type;
    options.params = tt_parameters(parameters);
    options.read_only = true;
    options.cursorOptions = CURSOR_OPT_NO_SCROLL;
    tt_source_depth++;
    PG_TRY();
    {
        source = SPI_cursor_parse_open(NULL, text_to_cstring(sql), &options);
    }
    PG_FINALLY();
    {
        tt_source_depth--;
    }
    PG_END_TRY();
    owner->source = source;
    if (source->strategy != PORTAL_ONE_SELECT)
        ereport(ERROR, (errcode(ERRCODE_INVALID_PARAMETER_VALUE), errmsg("source must be one read-only SELECT")));
    {
        ListCell *statement;
        foreach(statement, source->stmts) {
            PlannedStmt *planned = lfirst_node(PlannedStmt, statement);
            if (planned->commandType != CMD_SELECT || planned->hasModifyingCTE)
                ereport(ERROR, (errcode(ERRCODE_INVALID_PARAMETER_VALUE), errmsg("source must be one read-only SELECT")));
        }
    }
    owner->record_column = SPI_fnumber(source->tupDesc, record_column);
    /* NULL uses a column named id when there is one; a column the caller names must exist. */
    owner->id_column = SPI_fnumber(source->tupDesc, id_column == NULL ? "id" : id_column);
    if (owner->id_column < 0 && id_column == NULL)
        owner->id_column = 0;
    if (owner->record_column <= 0 || owner->id_column < 0)
        ereport(ERROR, (errcode(ERRCODE_UNDEFINED_COLUMN), errmsg("selected source column does not exist")));
    column_type = TupleDescAttr(source->tupDesc, owner->record_column - 1)->atttypid;
    if (column_type != TEXTOID && column_type != JSONOID && column_type != JSONBOID)
        ereport(ERROR, (errcode(ERRCODE_DATATYPE_MISMATCH), errmsg("source record must have type text, json or jsonb")));
    if (choices_column != NULL) {
        Oid choices_type;
        owner->choices_column = SPI_fnumber(source->tupDesc, choices_column);
        if (owner->choices_column <= 0)
            ereport(ERROR, (errcode(ERRCODE_UNDEFINED_COLUMN), errmsg("selected choices_column does not exist")));
        choices_type = TupleDescAttr(source->tupDesc, owner->choices_column - 1)->atttypid;
        if (choices_type != TEXTARRAYOID && choices_type != JSONOID && choices_type != JSONBOID && choices_type != TEXTOID)
            ereport(ERROR, (errcode(ERRCODE_DATATYPE_MISMATCH), errmsg("choices_column must have type text[], json, jsonb or text")));
        *kind = THINKTHEN_RECORD_JSON;
    } else {
        owner->choices_column = 0;
        *kind = column_type == TEXTOID ? THINKTHEN_RECORD_TEXT : THINKTHEN_RECORD_JSON;
    }
    return source;
}

/* A selected id as JSON text: a number, boolean or JSON value as it is, anything else quoted. */
static char *id_json(Datum value, Oid type)
{
    StringInfoData quoted;
    Oid output;
    bool variable;
    char *encoded;
    if (type == BOOLOID) return pstrdup(DatumGetBool(value) ? "true" : "false");
    getTypeOutputInfo(type, &output, &variable);
    encoded = OidOutputFunctionCall(output, value);
    if (type == JSONOID || type == JSONBOID || type == NUMERICOID || type == INT2OID
        || type == INT4OID || type == INT8OID || type == FLOAT4OID || type == FLOAT8OID)
        return encoded;
    initStringInfo(&quoted);
    escape_json(&quoted, encoded);
    return quoted.data;
}

void tt_fetch(TtOwner *owner, uint32 kind, MemoryContext fetch_context)
{
    thinkthen_sql_input *records;
    thinkthen_text *ids;
    uint64 index;
    uint64 count;
    int result;
    MemoryContext previous;
    tt_source_depth++;
    PG_TRY();
    {
        SPI_cursor_fetch(owner->source, true, TT_SOURCE_CHUNK_RECORDS);
    }
    PG_FINALLY();
    {
        tt_source_depth--;
    }
    PG_END_TRY();
    count = SPI_processed;
    if (count == 0) {
        SPI_freetuptable(SPI_tuptable);
        TT_BRIDGE(thinkthen_sql_call_end_input(owner->call));
        return;
    }
    previous = MemoryContextSwitchTo(fetch_context);
    records = palloc0(sizeof(*records) * count);
    ids = palloc0(sizeof(*ids) * count);
    for (index = 0; index < count; index++) {
        bool is_null;
        Datum value = SPI_getbinval(SPI_tuptable->vals[index], SPI_tuptable->tupdesc, owner->record_column, &is_null);
        text *record;
        size_t length;
        CHECK_FOR_INTERRUPTS();
        if (owner->id_column > 0) {
            bool id_null;
            Datum id_value = SPI_getbinval(SPI_tuptable->vals[index], SPI_tuptable->tupdesc, owner->id_column, &id_null);
            if (!id_null) {
                char *encoded = id_json(id_value, TupleDescAttr(SPI_tuptable->tupdesc, owner->id_column - 1)->atttypid);
                ids[index].data = tt_utf8(encoded, strlen(encoded), &length);
                ids[index].len = length;
            }
        }
        if (is_null) {
            records[index].kind = THINKTHEN_RECORD_MISSING;
            continue;
        }
        if (owner->choices_column > 0) {
            bool choices_null;
            Datum choices_value = SPI_getbinval(SPI_tuptable->vals[index], SPI_tuptable->tupdesc, owner->choices_column, &choices_null);
            Oid rec_type = TupleDescAttr(SPI_tuptable->tupdesc, owner->record_column - 1)->atttypid;
            Oid choices_type = TupleDescAttr(SPI_tuptable->tupdesc, owner->choices_column - 1)->atttypid;
            char *rec_str = rec_type == JSONBOID
                ? JsonbToCString(NULL, &DatumGetJsonbP(value)->root, 0)
                : text_to_cstring(DatumGetTextPP(value));
            StringInfoData payload;
            initStringInfo(&payload);
            appendStringInfoString(&payload, "{\"text\":");
            escape_json(&payload, rec_str);
            appendStringInfoString(&payload, ",\"candidates\":");
            if (choices_null) {
                appendStringInfoString(&payload, "null");
            } else if (choices_type == TEXTARRAYOID) {
                appendStringInfoString(&payload,
                    TextDatumGetCString(DirectFunctionCall1(array_to_json, choices_value)));
            } else if (choices_type == JSONBOID) {
                appendStringInfoString(&payload,
                    JsonbToCString(NULL, &DatumGetJsonbP(choices_value)->root, 0));
            } else if (choices_type == JSONOID) {
                appendStringInfoString(&payload, text_to_cstring(DatumGetTextPP(choices_value)));
            } else {
                char *raw = text_to_cstring(DatumGetTextPP(choices_value));
                if (is_valid_json_text(raw))
                    appendStringInfoString(&payload, raw);
                else
                    escape_json(&payload, raw);
            }
            appendStringInfoChar(&payload, '}');
            records[index].kind = THINKTHEN_RECORD_JSON;
            records[index].data = tt_utf8(payload.data, payload.len, &length);
            records[index].len = length;
            continue;
        }
        if (TupleDescAttr(SPI_tuptable->tupdesc, owner->record_column - 1)->atttypid == JSONBOID)
            record = cstring_to_text(JsonbToCString(NULL, &DatumGetJsonbP(value)->root, 0));
        else record = DatumGetTextPP(value);
        records[index].kind = kind;
        records[index].data = tt_utf8(VARDATA_ANY(record), VARSIZE_ANY_EXHDR(record), &length);
        records[index].len = length;
    }
    TT_BRIDGE(result = thinkthen_sql_call_send_with_ids(owner->call, records, ids, count, &owner->error));
    MemoryContextSwitchTo(previous);
    tt_check(owner, result);
    SPI_freetuptable(SPI_tuptable);
    MemoryContextReset(fetch_context);
}
