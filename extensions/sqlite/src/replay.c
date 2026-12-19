#include "internal.h"
#include <string.h>

/* A cursor owns a disk-backed spool. It never shares paid results with another
 * cursor or retains them after its SQL statement closes. Rows hold the host's
 * finished cells, in the table's column order, then whether the answer is JSON. */
int replay_open(Cursor *cursor) {
    Table *table=(Table *)cursor->base.pVtab;
    sqlite3_stmt *version=NULL;
    int result=sqlite3_prepare_v2(table->db,"PRAGMA data_version",-1,&version,NULL);
    if(result==SQLITE_OK && sqlite3_step(version)==SQLITE_ROW)cursor->data_version=sqlite3_column_int64(version,0);
    else result=SQLITE_ERROR;
    sqlite3_finalize(version);
    if(result!=SQLITE_OK)return cursor_error(cursor,result,"cannot read source version");
    result=sqlite3_open("", &cursor->replay);
    if(result==SQLITE_OK) result=sqlite3_exec(cursor->replay,
        "PRAGMA cache_size=-32; PRAGMA journal_mode=OFF;"
        "CREATE TABLE rows(position,id,record,answer,probability,status,error_code,error_message,"
        "error_http_status,source,detail,rule,answer_json);"
        "CREATE TABLE inputs(position INTEGER PRIMARY KEY,id,record)",NULL,NULL,NULL);
    /* A row's id is the source's own id column when the query names one, else the host's. */
    if(result==SQLITE_OK) result=sqlite3_prepare_v2(cursor->replay,
        "INSERT INTO rows SELECT ?1,CASE WHEN ?13 THEN id ELSE ?2 END,record,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12 "
        "FROM inputs WHERE position=?1 RETURNING *",-1,&cursor->save,NULL);
    if(result==SQLITE_OK) result=sqlite3_prepare_v2(cursor->replay,"INSERT INTO inputs VALUES(?,?,?)",-1,&cursor->input_save,NULL);
    if(result==SQLITE_OK) result=sqlite3_prepare_v2(cursor->replay,
        "SELECT CASE WHEN typeof(?2)='text' AND json_valid(?2) "
        "THEN json_object('text',?1,'candidates',json(?2)) "
        "ELSE json_object('text',?1,'candidates',?2) END",
        -1,&cursor->pack_json,NULL);
    return result==SQLITE_OK ? result : cursor_error(cursor,result,"cannot open result spool");
}
/* Retain exact native values, including invalid input storage classes and rank order. */
int replay_save_input(Cursor *cursor,sqlite3_value *id,sqlite3_value *record) {
    int result=sqlite3_bind_int64(cursor->input_save,1,++cursor->input_count);
    if(result==SQLITE_OK)result=id?sqlite3_bind_value(cursor->input_save,2,id):sqlite3_bind_null(cursor->input_save,2);
    if(result==SQLITE_OK)result=sqlite3_bind_value(cursor->input_save,3,record);
    if(result==SQLITE_OK){result=sqlite3_step(cursor->input_save);if(result==SQLITE_DONE)result=SQLITE_OK;}
    sqlite3_reset(cursor->input_save);
    return result;
}
static int bind_cell(sqlite3_stmt *statement,int slot,const thinkthen_sql_cell *cell) {
    switch(cell->kind) {
    case THINKTHEN_SQL_TEXT: case THINKTHEN_SQL_JSON:
        /* Empty text may come without bytes; it is still text, not NULL. */
        return sqlite3_bind_text64(statement,slot,cell->text.data?cell->text.data:"",cell->text.len,SQLITE_TRANSIENT,SQLITE_UTF8);
    case THINKTHEN_SQL_INTEGER: return sqlite3_bind_int64(statement,slot,cell->integer);
    case THINKTHEN_SQL_REAL: return sqlite3_bind_double(statement,slot,cell->real);
    case THINKTHEN_SQL_BOOLEAN: return sqlite3_bind_int(statement,slot,cell->boolean);
    default: return sqlite3_bind_null(statement,slot);
    }
}
/* Save a row's finished cells, which can be read only while the row is live, and show it. */
int replay_save(Cursor *cursor,const thinkthen_row *row) {
    sqlite3_reset(cursor->save);
    int result=SQLITE_OK,json=0;
    for(uint32_t column=THINKTHEN_SQL_COLUMN_POSITION;result==SQLITE_OK && column<=THINKTHEN_SQL_COLUMN_DETAIL;column++) {
        thinkthen_sql_cell cell;thinkthen_error error=THINKTHEN_ERROR_INIT;
        if(thinkthen_sql_row_cell(row,column,&cell,&error)!=THINKTHEN_OK) {
            char *message=NULL;int code=engine_error(&error,&message);
            code=cursor_error(cursor,code,message?message:"out of memory");sqlite3_free(message);return code;
        }
        if(column==THINKTHEN_SQL_COLUMN_ANSWER)json=cell.kind==THINKTHEN_SQL_JSON;
        result=bind_cell(cursor->save,(int)column+1,&cell);
    }
    if(result==SQLITE_OK) {
        thinkthen_sql_cell rule_cell;thinkthen_error error=THINKTHEN_ERROR_INIT;
        if(thinkthen_sql_row_cell(row,THINKTHEN_SQL_COLUMN_RULE,&rule_cell,&error)!=THINKTHEN_OK) {
            char *message=NULL;int code=engine_error(&error,&message);
            code=cursor_error(cursor,code,message?message:"out of memory");sqlite3_free(message);return code;
        }
        result=bind_cell(cursor->save,11,&rule_cell);
    }
    if(result==SQLITE_OK)result=sqlite3_bind_int(cursor->save,12,json);
    if(result==SQLITE_OK)result=sqlite3_bind_int(cursor->save,13,cursor->id_column>=0);
    if(result==SQLITE_OK)result=sqlite3_step(cursor->save);
    if(result!=SQLITE_ROW)return cursor_error(cursor,result==SQLITE_OK||result==SQLITE_DONE?SQLITE_ERROR:result,"cannot save result spool");
    cursor->shown=cursor->save;
    return SQLITE_OK;
}
int replay_next(Cursor *cursor) {
    int result=sqlite3_step(cursor->read);
    cursor->eof=result==SQLITE_DONE;
    if(result==SQLITE_DONE)return SQLITE_OK;
    if(result!=SQLITE_ROW)return cursor_error(cursor,result,"cannot read result spool");
    cursor->shown=cursor->read;
    ++cursor->rowid;
    return SQLITE_OK;
}
int replay_same(Cursor *cursor,int mask,sqlite3_value **argv) {
    Table *table=(Table *)cursor->base.pVtab;
    if(!cursor->replay || cursor->mask!=mask || cursor->changes!=sqlite3_total_changes64(table->db)
        || cursor->generation!=table->registration->connection->generation)return 0;
    int index=0;
    for(int n=0;n<ARG_COUNT;n++)if(mask&(1<<n)) {
        sqlite3_value *old=cursor->arguments[n], *value=argv[index++];
        int type=sqlite3_value_type(old);
        if(type!=sqlite3_value_type(value))return 0;
        if(type==SQLITE_INTEGER) {if(sqlite3_value_int64(old)!=sqlite3_value_int64(value))return 0;}
        else if(type==SQLITE_FLOAT) {if(sqlite3_value_double(old)!=sqlite3_value_double(value))return 0;}
        /* An empty or NULL value has no bytes to compare, and may have no pointer. */
        else if(sqlite3_value_bytes(old)!=sqlite3_value_bytes(value) || (sqlite3_value_bytes(old) &&
            memcmp(sqlite3_value_blob(old),sqlite3_value_blob(value),(size_t)sqlite3_value_bytes(old))))return 0;
    }
    sqlite3_stmt *version=NULL;
    int same=sqlite3_prepare_v2(table->db,"PRAGMA data_version",-1,&version,NULL)==SQLITE_OK
        && sqlite3_step(version)==SQLITE_ROW && sqlite3_column_int64(version,0)==cursor->data_version;
    sqlite3_finalize(version);
    return same;
}
