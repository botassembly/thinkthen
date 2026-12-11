#include "internal.h"
#include <string.h>

/* The arguments that belong to the call, not the question. */
int call_argument(int argument) {
    return argument == ARG_SOURCE || (argument >= ARG_PARAMS && argument <= ARG_NAME) || argument == ARG_RAISE;
}

int question_open(Cursor *cursor) {
    Table *table=(Table*)cursor->base.pVtab;
    thinkthen_error error=THINKTHEN_ERROR_INIT;
    thinkthen_question *question=NULL;
    thinkthen_sql_argument arguments[ARG_COUNT];
    size_t count=0;
    for(int argument=0;argument<ARG_COUNT;argument++) {
        if(!cursor->arguments[argument] || call_argument(argument))continue;
        arguments[count].name=(thinkthen_text){argument_names[argument],strlen(argument_names[argument])};
        arguments[count++].value=sql_cell(cursor->arguments[argument]);
    }
    int code=thinkthen_sql_question_from_arguments(table->registration->id,arguments,count,&question,&error);
    if(code==THINKTHEN_OK && table->registration->id==THINKTHEN_FUNCTION_ANNOTATE) {
        thinkthen_text shape[COL_COUNT];
        for(size_t n=0;n<COL_COUNT;n++){shape[n].data=tt_columns[n];shape[n].len=strcspn(tt_columns[n]," ");}
        code=thinkthen_question_validate_table_columns(question,shape,COL_COUNT,NULL,0,&error);
    }
    if(code==THINKTHEN_OK) {
        sqlite3_value *name=cursor->arguments[ARG_NAME];
        thinkthen_text text=name?(thinkthen_text){(const char*)sqlite3_value_text(name),(size_t)sqlite3_value_bytes(name)}:(thinkthen_text){0};
        code=thinkthen_sql_call_open_question(table->registration->connection->client,question,name?&text:NULL,&cursor->call,&error);
    }
    if(code==THINKTHEN_OK && cursor->arguments[ARG_RAISE]) {
        sqlite3_int64 enabled=sqlite3_value_int64(cursor->arguments[ARG_RAISE]);
        if(enabled!=0 && enabled!=1){thinkthen_question_free(question);return usage_error(cursor,"raise_if_failed must be 0 or 1");}
        code=thinkthen_sql_call_set_raise_if_failed(cursor->call,(uint8_t)enabled,&error);
    }
    thinkthen_question_free(question);
    if(code==THINKTHEN_OK)return SQLITE_OK;
    char *message=NULL;int result=engine_error(&error,&message);
    result=cursor_error(cursor,result,message?message:"out of memory");sqlite3_free(message);return result;
}
