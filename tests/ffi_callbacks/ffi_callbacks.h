/* Week 92 test library: synchronous (FFI-7) and retained (FFI-8, D3) callbacks. */
#ifndef AVOCET_FFI_CALLBACKS_H
#define AVOCET_FFI_CALLBACKS_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#ifdef _WIN32
#define FC_API __declspec(dllexport)
#else
#define FC_API
#endif

/* FFI-7: synchronous callbacks. The user data follows or precedes the callback, and the
 * callback receives it first, last, or where `ffi.callback(f, user_data: N)` says. */
FC_API int32_t fc_each(const int32_t *xs, size_t n, int32_t (*visit)(void *ud, int32_t x), void *ud);
FC_API double fc_fold(void *ud, double (*step)(double acc, float x, void *ud), double init, int32_t count);
FC_API void fc_words(void (*emit)(void *ud, const char *word, bool last), void *ud);
FC_API int64_t fc_pair(int64_t (*combine)(void *a, int64_t x, void *b), void *ud, int64_t x);
FC_API int64_t fc_invoke(int64_t (*callback)(void *, int64_t), void *context, int64_t value);
FC_API uint8_t fc_bytes(uint8_t (*map)(void *ud, uint8_t b, int16_t k), void *ud, uint8_t b);

/* FFI-8: retained callbacks, called later and from other threads. */
typedef void (*fc_handler)(void *ud, int32_t event);
FC_API void fc_set_handler(fc_handler handler, void *ud);
FC_API void fc_fire(int32_t event);
/* Calls the handler `count` times from a new thread and joins it before returning. */
FC_API void fc_fire_from_thread(int32_t first, int32_t count);

typedef int32_t (*fc_query)(int32_t x, void *ud);
FC_API void fc_set_query(fc_query query, void *ud);
FC_API int32_t fc_ask(int32_t x);
/* Asks from a new thread; `fc_ask_join` waits for it and returns the answer. */
FC_API void fc_ask_from_thread(int32_t x);
FC_API int32_t fc_ask_join(void);

#endif
