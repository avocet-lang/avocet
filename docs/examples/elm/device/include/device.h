/* A fake input device for the Elm example: a C thread presses keys and asks Avocet what each
 * key means through a retained callback (Week 92, FFI-8 and D3). */
#ifndef ELM_DEVICE_H
#define ELM_DEVICE_H

#include <stddef.h>
#include <stdint.h>

#ifdef _WIN32
#define DEV_API __declspec(dllexport)
#else
#define DEV_API
#endif

/* Turns a key code into a message code, or -1 to ignore the key. */
typedef int32_t (*dev_decode)(void *ud, int32_t key);

/* Keeps `decode` until the next call; `NULL` stops listening. */
DEV_API void dev_listen(dev_decode decode, void *ud);
/* Copies `keys` and presses them in order on a device thread. */
DEV_API void dev_start(const int32_t *keys, int32_t n);
/* 1 while the device thread still presses keys. */
DEV_API int32_t dev_busy(void);
/* Joins the device thread and writes up to `cap` message codes to `out`; returns their count. */
DEV_API int32_t dev_take(int32_t *out, int32_t cap);

#endif
