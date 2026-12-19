#include "internal.h"
#include <string.h>
#include <stdlib.h>
#include "rules.h"

SQLITE_EXTENSION_INIT1

const char *const argument_names[ARG_COUNT] = {"source_sql","routine_id","question","choices","choices_field",
    "none_of_the_above","labels","levels","kinds","rules","questions","threshold","low","high","top","field",
    "params","record_column","id_column","choices_column","format","name","yes_means","no_means","descriptions",
    "distinct_mode","max_asks_per_record","raise_if_failed"};
const char *const tt_columns[COL_COUNT] = {"position INTEGER","id","record","answer","probability REAL","status TEXT",
    "error_code TEXT","error_message TEXT","error_http_status INTEGER","source TEXT","detail TEXT"};

static int is_function(Table *table, const char *name) {
    return !table->registration->is_run && strcmp(table->registration->function, name) == 0;
}
static int visible_columns(Table *table) {
    return table->registration->is_run ? COL_COUNT + 1 : COL_COUNT;
}
static int exposed(Table *table, int argument) {
    if (table->registration->is_run) {
        return argument == ARG_SOURCE || argument == ARG_ROUTINE || argument == ARG_PARAMS ||
            argument == ARG_RECORD || argument == ARG_ID || argument == ARG_FORMAT ||
            argument == ARG_DISTINCT || argument == ARG_MAX_ASKS || argument == ARG_RAISE;
    }
    const char *function = table->registration->function;
    if (argument == ARG_ROUTINE || argument == ARG_DISTINCT || argument == ARG_MAX_ASKS) return 0;
    if (argument == ARG_CHOICES_COLUMN) return is_function(table, "choose");
    if (argument == ARG_SOURCE || (argument >= ARG_PARAMS && argument <= ARG_NAME && argument != ARG_CHOICES_COLUMN)) return 1;
    /* SQL keywords true and false name the shared answer meanings. */
    if (argument == ARG_YES_MEANS) return tt_argument(function, "yes_means");
    if (argument == ARG_NO_MEANS) return tt_argument(function, "no_means");
    if (argument == ARG_DESCRIPTIONS)
        return tt_argument(function, "choices") || tt_argument(function, "labels") || tt_argument(function, "levels");
    if (argument == ARG_RAISE) return !is_function(table, "filter");
    return tt_argument(function, argument_names[argument]);
}
static int connect_table(sqlite3 *db, void *aux, int argc, const char *const *argv,
                         sqlite3_vtab **output, char **error) {
    (void)argc; (void)argv; (void)error;
    int result = sqlite3_vtab_config(db, SQLITE_VTAB_DIRECTONLY);
    if (result != SQLITE_OK) return result;
    Table *table = sqlite3_malloc64(sizeof(*table));
    if (!table) return SQLITE_NOMEM;
    memset(table,0,sizeof(*table)); table->db=db; table->registration=aux;
    sqlite3_str *schema=sqlite3_str_new(db);
    sqlite3_str_appendall(schema,"CREATE TABLE x(");
    for (int n=0;n<COL_COUNT;n++) sqlite3_str_appendf(schema,"%s%s",n?",":"",tt_columns[n]);
    if (table->registration->is_run) sqlite3_str_appendall(schema,",rule TEXT");
    for(int n=0;n<ARG_COUNT;n++) if(exposed(table,n)) {
        sqlite3_str_appendf(schema,",%s HIDDEN",argument_names[n]); table->arguments[table->argument_count++]=n;
    }
    sqlite3_str_appendall(schema,")");
    char *declaration=sqlite3_str_finish(schema);
    result=declaration ? sqlite3_declare_vtab(db,declaration) : SQLITE_NOMEM;
    sqlite3_free(declaration);
    if(result!=SQLITE_OK) {sqlite3_free(table);return result;}
    *output=&table->base; return SQLITE_OK;
}
static int best_index(sqlite3_vtab *base, sqlite3_index_info *index) {
    Table *table=(Table*)base;
    if (table->registration->connection->source_depth > 0) {
        base->zErrMsg=sqlite3_mprintf("usage.not-allowed: nested thinkthen_* calls inside source_sql are not allowed");
        return SQLITE_ERROR;
    }
    int col_count = visible_columns(table);
    int argument=1,mask=0;
    for(int n=0;n<table->argument_count;n++) {
        int found=-1, key=table->arguments[n];
        for(int i=0;i<index->nConstraint;i++) {
            if(index->aConstraint[i].iColumn!=col_count+n) continue;
            if(!index->aConstraint[i].usable) return SQLITE_CONSTRAINT;
            if(index->aConstraint[i].op!=SQLITE_INDEX_CONSTRAINT_EQ || found!=-1) {
                base->zErrMsg=sqlite3_mprintf("usage.argument: %s takes one value, as %s = ...",argument_names[key],argument_names[key]);
                return SQLITE_ERROR;
            }
            found=i;
        }
        if(found<0) {
            if(key==ARG_SOURCE) {
                base->zErrMsg=sqlite3_mprintf("usage.argument: source_sql is required for thinkthen_%s",table->registration->function);
                return SQLITE_ERROR;
            }
            if(key==ARG_ROUTINE && table->registration->is_run) {
                base->zErrMsg=sqlite3_mprintf("usage.argument: routine_id is required for thinkthen_run");
                return SQLITE_ERROR;
            }
            continue;
        }
        index->aConstraintUsage[found].argvIndex=argument++;index->aConstraintUsage[found].omit=1;mask|=1<<key;
    }
    index->idxNum=mask;index->estimatedCost=1000000;index->estimatedRows=1000;return SQLITE_OK;
}
static int disconnect_table(sqlite3_vtab *table) {sqlite3_free(table);return SQLITE_OK;}
static int open_cursor(sqlite3_vtab *table, sqlite3_vtab_cursor **output) {
    Cursor *cursor=sqlite3_malloc64(sizeof(*cursor));if(!cursor)return SQLITE_NOMEM;
    memset(cursor,0,sizeof(*cursor));cursor->base.pVtab=table;cursor->eof=1;
    *output=&cursor->base;return SQLITE_OK;
}
static int close_cursor(sqlite3_vtab_cursor *base) {cursor_clear((Cursor*)base);sqlite3_free(base);return SQLITE_OK;}

static int filter_cursor(sqlite3_vtab_cursor *base, int mask, const char *plan, int argc, sqlite3_value **argv) {
    (void)plan;(void)argc;
    Cursor *cursor=(Cursor*)base;Table *table=(Table*)base->pVtab;
    if (table->registration->connection->source_depth > 0)
        return cursor_error(cursor, SQLITE_ERROR, "usage.not-allowed: nested thinkthen_* calls inside source_sql are not allowed");
    if(replay_same(cursor,mask,argv)) {
        while(!cursor->complete) {
            int result=cursor_advance(cursor);if(result!=SQLITE_OK)return result;
        }
    }
    if(replay_same(cursor,mask,argv)) {
        cursor->rowid=0;
        if(!cursor->read && sqlite3_prepare_v2(cursor->replay,"SELECT * FROM rows ORDER BY rowid",-1,&cursor->read,NULL)!=SQLITE_OK)
            return cursor_error(cursor,SQLITE_ERROR,"cannot rewind result spool");
        sqlite3_reset(cursor->read);
        return cursor_advance(cursor);
    }
    cursor_clear(cursor);cursor->rowid=0;
    cursor->mask=mask;cursor->changes=sqlite3_total_changes64(table->db);
    cursor->generation=table->registration->connection->generation;
    int opened=replay_open(cursor);if(opened!=SQLITE_OK)return opened;
    int index=0;
    static const char *const type_names[]={"","an integer","a real number","text","a blob","NULL"};
    for(int n=0;n<ARG_COUNT;n++) if(mask&(1<<n)) {
        int type=sqlite3_value_type(argv[index]);
        /* The extension checks its own arguments; the host types and checks the question's. */
        if(call_argument(n)) {
            if(n==ARG_RAISE || n==ARG_MAX_ASKS) {
                if(type!=SQLITE_INTEGER)
                    return usage_error(cursor,"%s must be an integer, not %s",argument_names[n],type_names[type]);
            } else if(n==ARG_DISTINCT) {
                if(type!=SQLITE_INTEGER && type!=SQLITE_TEXT && type!=SQLITE_NULL)
                    return usage_error(cursor,"distinct_mode must be an integer or text, not %s",type_names[type]);
            } else if(type!=SQLITE_TEXT) {
                return usage_error(cursor,"%s must be text, not %s",argument_names[n],type_names[type]);
            }
        }
        cursor->arguments[n]=sqlite3_value_dup(argv[index++]);
        if(!cursor->arguments[n])return cursor_error(cursor,SQLITE_NOMEM,"out of memory");
    }
    int result=source_open(cursor);if(result!=SQLITE_OK)return result;
    Connection *connection=table->registration->connection;char *message=NULL;
    result=connection_default(connection,&message);
    if(result!=SQLITE_OK) {result=cursor_error(cursor,result,message?message:"out of memory");sqlite3_free(message);return result;}
    cursor->generation=connection->generation;
    result=question_open(cursor);
    return result==SQLITE_OK ? cursor_advance(cursor) : result;
}
static int next_cursor(sqlite3_vtab_cursor *base) {return cursor_advance((Cursor*)base);}
static int eof_cursor(sqlite3_vtab_cursor *base) {return ((Cursor*)base)->eof;}
static int rowid_cursor(sqlite3_vtab_cursor *base,sqlite3_int64 *id) {*id=((Cursor*)base)->rowid;return SQLITE_OK;}
static const sqlite3_module module={.iVersion=1,.xConnect=connect_table,.xBestIndex=best_index,.xDisconnect=disconnect_table,
    .xOpen=open_cursor,.xClose=close_cursor,.xFilter=filter_cursor,.xNext=next_cursor,.xEof=eof_cursor,.xColumn=cursor_column,.xRowid=rowid_cursor};
static void version(sqlite3_context *context,int argc,sqlite3_value **argv) {
    (void)argc;(void)argv;
    sqlite3_result_text(context,thinkthen_version(),-1,SQLITE_STATIC);
}
static void registration_free(void *pointer) {Registration *registration=pointer;connection_release(registration->connection);sqlite3_free(registration);}

/* Build the connection's settings from every setting it was given, with name set to value
 * when name is not NULL, and open a client when they changed. The host types each value. */
static int connection_settings(Connection *connection, const char *name, sqlite3_value *value, char **diagnostic) {
    int count=connection->given_count, replaced=-1;
    thinkthen_sql_argument *arguments=sqlite3_malloc64(sizeof(*arguments)*(size_t)(count+1));
    if(!arguments)return SQLITE_NOMEM;
    for(int n=0;n<count;n++) {
        if(name && !strcmp(connection->given[n].name,name))replaced=n;
        arguments[n].name=(thinkthen_text){connection->given[n].name,strlen(connection->given[n].name)};
        arguments[n].value=sql_cell(n==replaced?value:connection->given[n].value);
    }
    if(name && replaced<0) {
        arguments[count].name=(thinkthen_text){name,strlen(name)};
        arguments[count++].value=sql_cell(value);
    }
    thinkthen_buffer settings={0};thinkthen_error error=THINKTHEN_ERROR_INIT;
    int result=thinkthen_sql_settings_from_arguments(arguments,(size_t)count,&settings,&error)==THINKTHEN_OK
        ? connection_client(connection,&settings,diagnostic) : engine_error(&error,diagnostic);
    sqlite3_free(arguments);
    if(result!=SQLITE_OK || !name)return result;
    /* Keep what the host accepted, so the next change passes it again. */
    sqlite3_value *copy=sqlite3_value_dup(value);
    if(!copy)return SQLITE_NOMEM;
    if(replaced>=0) {sqlite3_value_free(connection->given[replaced].value);connection->given[replaced].value=copy;return SQLITE_OK;}
    Setting *grown=sqlite3_realloc64(connection->given,sizeof(*grown)*(size_t)(connection->given_count+1));
    char *kept=sqlite3_mprintf("%s",name);
    if(!grown || !kept) {sqlite3_value_free(copy);sqlite3_free(kept);if(grown)connection->given=grown;return SQLITE_NOMEM;}
    connection->given=grown;
    connection->given[connection->given_count++]=(Setting){kept,copy};
    return SQLITE_OK;
}
int connection_default(Connection *connection, char **diagnostic) {
    return connection->client ? SQLITE_OK : connection_settings(connection,NULL,NULL,diagnostic);
}
static void set_setting(sqlite3_context *context,int argc,sqlite3_value **argv) {
    (void)argc;
    Connection *connection=sqlite3_user_data(context);
    const char *name=(const char*)sqlite3_value_text(argv[0]);
    if(name && memchr(name,'\0',(size_t)sqlite3_value_bytes(argv[0]))) {
        sqlite3_result_error(context,"usage.settings: a setting name must not contain a zero byte",-1);
        return;
    }
    char *message=NULL;
    int result=connection_settings(connection,name?name:"",argv[1],&message);
    if(result==SQLITE_OK)sqlite3_result_int(context,1);
    else if(result==SQLITE_NOMEM)sqlite3_result_error_nomem(context);
    else sqlite3_result_error(context,message,-1);
    sqlite3_free(message);
}
#ifdef _WIN32
__declspec(dllexport)
#else
__attribute__((visibility("default")))
#endif
int sqlite3_thinkthensqlite_init(sqlite3 *db,char **error,const sqlite3_api_routines *api) {
    SQLITE_EXTENSION_INIT2(api);
    if(!thinkthen_abi_compatible(THINKTHEN_ABI_VERSION,thinkthen_abi_version())) {
        *error=sqlite3_mprintf("%s: %s",THINKTHEN_ABI_ERROR_CODE,THINKTHEN_ABI_ERROR_MESSAGE);return *error?SQLITE_ERROR:SQLITE_NOMEM;
    }
    if(sqlite3_libversion_number()<3041000) {*error=sqlite3_mprintf("ThinkThen requires SQLite 3.41.0 or newer");return *error?SQLITE_ERROR:SQLITE_NOMEM;}
    static const struct {const char *module; thinkthen_function id;} modules[]={
        {"thinkthen_decide",THINKTHEN_FUNCTION_DECIDE},{"thinkthen_choose",THINKTHEN_FUNCTION_CHOOSE},
        {"thinkthen_tag",THINKTHEN_FUNCTION_TAG},{"thinkthen_score",THINKTHEN_FUNCTION_SCORE},
        {"thinkthen_filter",THINKTHEN_FUNCTION_FILTER},{"thinkthen_rank",THINKTHEN_FUNCTION_RANK},
        {"thinkthen_find",THINKTHEN_FUNCTION_FIND},{"thinkthen_annotate",THINKTHEN_FUNCTION_ANNOTATE},
        {"thinkthen_recognize",THINKTHEN_FUNCTION_RECOGNIZE},{"thinkthen_relate",THINKTHEN_FUNCTION_RELATE}};
    Connection *connection=sqlite3_malloc64(sizeof(*connection));if(!connection)return SQLITE_NOMEM;
    memset(connection,0,sizeof(*connection));connection->references=1;
    int result=SQLITE_OK;
    size_t registered=0;
    for(size_t n=0;n<sizeof(modules)/sizeof(modules[0]);n++) {
        Registration *registration=sqlite3_malloc64(sizeof(*registration));if(!registration){result=SQLITE_NOMEM;break;}
        registration->connection=connection;registration->function=modules[n].module+sizeof("thinkthen_")-1;
        registration->id=modules[n].id;registration->is_run=0;++connection->references;
        result=sqlite3_create_module_v2(db,modules[n].module,&module,registration,registration_free);if(result!=SQLITE_OK)break;
        ++registered;
    }
    if(result==SQLITE_OK) {
        Registration *run_reg=sqlite3_malloc64(sizeof(*run_reg));
        if(!run_reg)result=SQLITE_NOMEM;
        else {
            run_reg->connection=connection;run_reg->function="run";run_reg->id=THINKTHEN_FUNCTION_DECIDE;run_reg->is_run=1;
            ++connection->references;
            result=sqlite3_create_module_v2(db,"thinkthen_run",&module,run_reg,registration_free);
        }
    }
    if(result==SQLITE_OK)result=call_register(db,connection);
    if(result==SQLITE_OK) {++connection->references;result=sqlite3_create_function_v2(db,"thinkthen_set",2,SQLITE_UTF8|SQLITE_DIRECTONLY,connection,set_setting,NULL,NULL,connection_release);}
    if(result==SQLITE_OK) {
        result=sqlite3_create_function_v2(db,"thinkthen_version",0,SQLITE_UTF8|SQLITE_DETERMINISTIC|SQLITE_INNOCUOUS,NULL,version,NULL,NULL,NULL);
        if(result!=SQLITE_OK) sqlite3_create_function_v2(db,"thinkthen_set",2,SQLITE_UTF8,NULL,NULL,NULL,NULL,NULL);
    }
    /* SQLite unloads a failed extension without removing its registrations. */
    if(result!=SQLITE_OK) {
        while(registered) sqlite3_create_module_v2(db,modules[--registered].module,NULL,NULL,NULL);
        sqlite3_create_module_v2(db,"thinkthen_run",NULL,NULL,NULL);
        sqlite3_create_module_v2(db,"thinkthen_call",NULL,NULL,NULL);
    }
    connection_release(connection);return result==SQLITE_OK ? SQLITE_OK_LOAD_PERMANENTLY : result;
}
