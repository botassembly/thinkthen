#ifndef THINKTHEN_PG_INTERNAL_H
#define THINKTHEN_PG_INTERNAL_H

#include "postgres.h"
#include "fmgr.h"
#include "funcapi.h"
#include "executor/spi.h"
#include "nodes/params.h"
#include "utils/memutils.h"
#include <pthread.h>
#include <signal.h>
#include "thinkthen_sql.h"
#include "utils/jsonb.h"

typedef struct TtOwner {
    thinkthen_sql_call *call;
    thinkthen_question *question;
    thinkthen_sql_routine *routine;
    thinkthen_function function;
    int record_column;
    int id_column;
    int choices_column;
    thinkthen_client *temporary_client;
    thinkthen_row row;
    thinkthen_buffer result;
    thinkthen_error error;
    Portal source;
    bool spi_connected;
    bool raise_if_failed;
    /* jsonb_populate_record over the result row, which types its nested columns. */
    FmgrInfo populate;
    Datum empty_row;
    MemoryContextCallback cleanup;
} TtOwner;

/* Store every returned owner before restoring signals. No PostgreSQL API or
 * throwing callback may run inside this boundary. New descendants inherit it. */
#define TT_BRIDGE(action) do { \
    sigset_t tt_saved; \
    tt_block_signals(&tt_saved); \
    action; \
    tt_restore_signals(&tt_saved); \
} while (0)

void tt_block_signals(sigset_t *saved);
void tt_restore_signals(const sigset_t *saved);
void tt_release(void *context);
void tt_check(TtOwner *owner, int result);
int tt_sqlstate(int code);
void tt_raise(int code, const char *message);
thinkthen_client *tt_client(TtOwner *owner);
const char *tt_routines_dir(void);
void tt_forbid_reentrant(void);
char *tt_utf8(const char *source, size_t length, size_t *converted_length);
text *tt_server_text(const char *source, size_t length);
ParamListInfo tt_parameters(Jsonb *parameters);
void tt_question(TtOwner *owner, FunctionCallInfo fcinfo, bool has_choices_column);
Portal tt_source(TtOwner *owner, text *sql, Jsonb *parameters, const char *record_column, const char *id_column, const char *choices_column, uint32 *kind);
void tt_fetch(TtOwner *owner, uint32 kind, MemoryContext fetch_context);
void tt_rows(TtOwner *owner, TupleDesc description);
void tt_emit(TtOwner *owner, ReturnSetInfo *result);

#endif
