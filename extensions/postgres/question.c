#include "pg_internal.h"
#include "catalog/pg_type_d.h"
#include "utils/array.h"
#include "utils/builtins.h"
#include "utils/syscache.h"
#include "catalog/pg_proc.h"

/* The question arguments, as the library's question builder names them. */
static const char *const question_arguments[] = {"question", "choices", "labels", "levels", "kinds", "rules",
    "questions", "threshold", "low", "high", "top", "field", "yes_means", "no_means", "descriptions",
    "choices_field", "none_of_the_above", "unit"};

static int argument(FunctionCallInfo fcinfo, const char *name, Oid *type)
{
    Oid *types;
    char **names;
    char *modes;
    HeapTuple procedure = SearchSysCache1(PROCOID, ObjectIdGetDatum(fcinfo->flinfo->fn_oid));
    int count = get_func_arg_info(procedure, &types, &names, &modes);
    int index;
    int found = -1;
    for (index = 0; index < count && index < PG_NARGS() && found < 0; index++)
        if (names != NULL && !strcmp(names[index], name)) found = index;
    if (found >= 0 && type != NULL)
        *type = types[found];
    ReleaseSysCache(procedure);
    return found;
}

/* A required argument or list item that is SQL NULL keeps the engine's code. */
static void null_argument(TtOwner *owner, const char *name)
{
    int code;
    TT_BRIDGE(code = thinkthen_question_conversion_error(&owner->error));
    (void)code;
    ereport(ERROR, (errcode(ERRCODE_NULL_VALUE_NOT_ALLOWED), errmsg("%s cannot be SQL NULL", name),
        errdetail_internal("%s", thinkthen_code_name(owner->error.code))));
}

/* One argument as the library reads it: a number, or text, or a list or object as JSON. */
static thinkthen_sql_cell cell(FunctionCallInfo fcinfo, int index, Oid type)
{
    thinkthen_sql_cell value = {.kind = THINKTHEN_SQL_JSON};
    char *contents;
    size_t length;
    if (type == FLOAT8OID) return (thinkthen_sql_cell){.kind = THINKTHEN_SQL_REAL, .real = PG_GETARG_FLOAT8(index)};
    if (type == INT8OID) return (thinkthen_sql_cell){.kind = THINKTHEN_SQL_INTEGER, .integer = PG_GETARG_INT64(index)};
    if (type == TEXTOID) {
        value.kind = THINKTHEN_SQL_TEXT;
        contents = text_to_cstring(PG_GETARG_TEXT_PP(index));
    } else if (type == JSONBOID)
        contents = JsonbToCString(NULL, &PG_GETARG_JSONB_P(index)->root, 0);
    else
        contents = TextDatumGetCString(DirectFunctionCall1(array_to_json, PG_GETARG_DATUM(index)));
    value.text.data = tt_utf8(contents, strlen(contents), &length);
    value.text.len = length;
    return value;
}

/* The library builds the question from the SQL arguments, by name, and refuses a bad one. */
void tt_question(TtOwner *owner, FunctionCallInfo fcinfo, bool has_choices_column)
{
    thinkthen_sql_argument arguments[lengthof(question_arguments) + 2];
    size_t count = 0;
    size_t name;
    int index;
    int code;
    for (name = 0; name < lengthof(question_arguments); name++) {
        const char *key = question_arguments[name];
        bool required = name < 7;
        Oid type = InvalidOid;
        index = argument(fcinfo, key, &type);
        if (index < 0) continue;
        if (PG_ARGISNULL(index)) {
            if (required) null_argument(owner, key);
            continue;
        }
        if (has_choices_column && (!strcmp(key, "choices_field") || !strcmp(key, "field")))
            tt_raise(THINKTHEN_CODE_USAGE_ARGUMENT,
                "choices_column cannot be combined with choices_field or field");
        if (type == TEXTARRAYOID && array_contains_nulls(PG_GETARG_ARRAYTYPE_P(index)))
            null_argument(owner, key);
        arguments[count].name.data = key;
        arguments[count].name.len = strlen(key);
        arguments[count].value = cell(fcinfo, index, type);
        count++;
    }
    if (has_choices_column) {
        arguments[count].name.data = "field";
        arguments[count].name.len = 5;
        arguments[count].value = (thinkthen_sql_cell){.kind = THINKTHEN_SQL_TEXT, .text = {"/text", 5}};
        count++;
        arguments[count].name.data = "choices_field";
        arguments[count].name.len = 13;
        arguments[count].value = (thinkthen_sql_cell){.kind = THINKTHEN_SQL_TEXT, .text = {"/candidates", 11}};
        count++;
    }
    TT_BRIDGE(code = thinkthen_sql_question_from_arguments(owner->function, arguments, count, &owner->question, &owner->error));
    tt_check(owner, code);
    index = argument(fcinfo, "raise_if_failed", NULL);
    owner->raise_if_failed = index >= 0 && !PG_ARGISNULL(index) && PG_GETARG_BOOL(index);
}
