#include "pg_internal.h"
#include "access/htup_details.h"
#include "catalog/pg_type_d.h"
#include "lib/stringinfo.h"
#include "nodes/makefuncs.h"
#include "utils/builtins.h"
#include "utils/fmgroids.h"
#include "utils/json.h"
#include "utils/lsyscache.h"

/* Each result column the library finishes, by name; record is the row's own input. */
static const char *const column_names[] = {"position", "id", "answer", "probability", "status", "error_code",
    "error_message", "error_http_status", "source", "detail", "rule"};
static const int host_columns[] = {THINKTHEN_SQL_COLUMN_POSITION, THINKTHEN_SQL_COLUMN_ID_JSON,
    THINKTHEN_SQL_COLUMN_ANSWER, THINKTHEN_SQL_COLUMN_PROBABILITY, THINKTHEN_SQL_COLUMN_STATUS,
    THINKTHEN_SQL_COLUMN_ERROR_CODE, THINKTHEN_SQL_COLUMN_ERROR_MESSAGE, THINKTHEN_SQL_COLUMN_ERROR_HTTP_STATUS,
    THINKTHEN_SQL_COLUMN_SOURCE, THINKTHEN_SQL_COLUMN_DETAIL, THINKTHEN_SQL_COLUMN_RULE};

/* Prepare jsonb_populate_record over the result row, so PostgreSQL's own JSON functions give
 * each nested column, such as a span or a list of names, its type. */
void tt_rows(TtOwner *owner, TupleDesc description)
{
    Datum *values = palloc0(sizeof(Datum) * description->natts);
    bool *nulls = palloc(sizeof(bool) * description->natts);
    List *arguments;
    memset(nulls, true, sizeof(bool) * description->natts);
    BlessTupleDesc(description);
    owner->empty_row = HeapTupleGetDatum(heap_form_tuple(description, values, nulls));
    arguments = list_make2(makeNullConst(RECORDOID, description->tdtypmod, InvalidOid),
        makeNullConst(JSONBOID, -1, InvalidOid));
    fmgr_info(F_JSONB_POPULATE_RECORD, &owner->populate);
    fmgr_info_set_expr((Node *)makeFuncExpr(F_JSONB_POPULATE_RECORD, RECORDOID, arguments,
        InvalidOid, InvalidOid, COERCE_EXPLICIT_CALL), &owner->populate);
}

/* One finished value as the text its column's input function reads. */
static char *cell_text(const thinkthen_sql_cell *cell)
{
    if ((cell->kind == THINKTHEN_SQL_TEXT || cell->kind == THINKTHEN_SQL_JSON) && cell->text.len == 0)
        return pstrdup("");
    if (cell->kind == THINKTHEN_SQL_TEXT || cell->kind == THINKTHEN_SQL_JSON)
        return text_to_cstring(tt_server_text(cell->text.data, cell->text.len));
    if (cell->kind == THINKTHEN_SQL_INTEGER) return psprintf(INT64_FORMAT, cell->integer);
    if (cell->kind == THINKTHEN_SQL_REAL) return psprintf("%.17g", cell->real);
    return pstrdup(cell->boolean ? "true" : "false");
}

void tt_emit(TtOwner *owner, ReturnSetInfo *result)
{
    TupleDesc description = result->setDesc;
    Datum *values = palloc0(sizeof(Datum) * description->natts);
    bool *nulls = palloc0(sizeof(bool) * description->natts);
    bool *nested = palloc0(sizeof(bool) * description->natts);
    StringInfoData json;
    int column;
    int code;
    initStringInfo(&json);
    for (column = 0; column < description->natts; column++) {
        Form_pg_attribute attribute = TupleDescAttr(description, column);
        const char *name = NameStr(attribute->attname);
        thinkthen_sql_cell cell = {0};
        int host = -1;
        size_t index;
        Oid input;
        Oid parameter;
        for (index = 0; index < lengthof(column_names); index++)
            if (!strcmp(name, column_names[index])) host = host_columns[index];
        if (host < 0) {
            thinkthen_record_view original;
            TT_BRIDGE(code = thinkthen_row_original(&owner->row, &original, &owner->error));
            tt_check(owner, code);
            nulls[column] = original.kind == THINKTHEN_RECORD_MISSING || original.kind == THINKTHEN_RECORD_INVALID;
            if (!nulls[column]) values[column] = PointerGetDatum(tt_server_text((const char *)original.data, original.len));
            continue;
        }
        TT_BRIDGE(code = thinkthen_sql_row_cell(&owner->row, host, &cell, &owner->error));
        tt_check(owner, code);
        nulls[column] = cell.kind == THINKTHEN_SQL_NULL;
        if (nulls[column]) continue;
        if (cell.kind == THINKTHEN_SQL_JSON && attribute->atttypid != JSONBOID) {
            /* A nested value; jsonb_populate_record below gives it the column's type. */
            appendStringInfoChar(&json, json.len ? ',' : '{');
            escape_json(&json, name);
            appendStringInfoChar(&json, ':');
            appendStringInfoString(&json, cell_text(&cell));
            nested[column] = true;
            continue;
        }
        getTypeInputInfo(attribute->atttypid, &input, &parameter);
        if (attribute->atttypid == JSONBOID && cell.kind == THINKTHEN_SQL_TEXT) {
            StringInfoData quoted;
            initStringInfo(&quoted);
            escape_json(&quoted, cell_text(&cell));
            values[column] = OidInputFunctionCall(input, quoted.data, parameter, attribute->atttypmod);
        } else {
            values[column] = OidInputFunctionCall(input, cell_text(&cell), parameter, attribute->atttypmod);
        }
    }
    if (json.len) {
        LOCAL_FCINFO(populate, 2);
        HeapTupleData row;
        appendStringInfoChar(&json, '}');
        InitFunctionCallInfoData(*populate, &owner->populate, 2, InvalidOid, NULL, NULL);
        populate->args[0].value = owner->empty_row;
        populate->args[0].isnull = false;
        populate->args[1].value = DirectFunctionCall1(jsonb_in, CStringGetDatum(json.data));
        populate->args[1].isnull = false;
        row.t_data = DatumGetHeapTupleHeader(FunctionCallInvoke(populate));
        row.t_len = HeapTupleHeaderGetDatumLength(row.t_data);
        ItemPointerSetInvalid(&row.t_self);
        row.t_tableOid = InvalidOid;
        for (column = 0; column < description->natts; column++)
            if (nested[column]) values[column] = heap_getattr(&row, column + 1, description, &nulls[column]);
    }
    tuplestore_putvalues(result->setResult, description, values, nulls);
    TT_BRIDGE(thinkthen_row_free(&owner->row));
}
