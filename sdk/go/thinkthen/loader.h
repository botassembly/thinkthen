#ifndef THINKTHEN_GO_LOADER_H
#define THINKTHEN_GO_LOADER_H
#include "thinkthen.h"
int tt_load_failed(void);
const char *tt_load(const char *path, uint32_t required);
int32_t tt_client_open(const char *, size_t, thinkthen_client **, thinkthen_buffer *);
void tt_client_free(thinkthen_client *);
int32_t tt_open(const thinkthen_client *, const char *, size_t, thinkthen_general **, thinkthen_buffer *);
int32_t tt_send(thinkthen_general *, const char *, size_t, thinkthen_buffer *);
void tt_end_input(thinkthen_general *);
uint64_t tt_settled(const thinkthen_general *);
int32_t tt_row_string(const char *, size_t, thinkthen_buffer *, thinkthen_buffer *);
int32_t tt_next(thinkthen_general *, thinkthen_buffer *, thinkthen_buffer *);
void tt_cancel(const thinkthen_general *);
void tt_free(thinkthen_general *);
int32_t tt_error(const char *, size_t, thinkthen_buffer *);
void tt_buffer_free(thinkthen_buffer *);
#endif
