/* Build: gcc -shared -o build/elm_device.dll -Wl,--out-implib,build/libelm_device.a native/device.c
 *        cc -fPIC -shared -o build/libelm_device.so native/device.c -lpthread */
#include "../include/device.h"

#include <stdlib.h>
#include <string.h>

#ifdef _WIN32
#include <windows.h>
static HANDLE worker;
static DWORD WINAPI run(LPVOID unused);
static void start(void) { worker = CreateThread(NULL, 0, run, NULL, 0, NULL); }
static void join(void) {
    if (worker) {
        WaitForSingleObject(worker, INFINITE);
        CloseHandle(worker);
        worker = NULL;
    }
}
#define RUN_RETURN return 0
#else
#include <pthread.h>
static pthread_t worker;
static int started;
static void *run(void *unused);
static void start(void) { started = pthread_create(&worker, NULL, run, NULL) == 0; }
static void join(void) {
    if (started) {
        pthread_join(worker, NULL);
        started = 0;
    }
}
#define RUN_RETURN return NULL
#endif

static dev_decode decode_fn;
static void *decode_ud;
static int32_t *pending;
static int32_t *codes;
static int32_t pending_n, codes_n;
static volatile int32_t busy;

void dev_listen(dev_decode decode, void *ud) {
    decode_fn = decode;
    decode_ud = ud;
}

#ifdef _WIN32
static DWORD WINAPI run(LPVOID unused)
#else
static void *run(void *unused)
#endif
{
    (void)unused;
    for (int32_t i = 0; i < pending_n; i++) {
        /* Blocks until the registering thread polls its callbacks. */
        int32_t code = decode_fn ? decode_fn(decode_ud, pending[i]) : -1;
        if (code >= 0) codes[codes_n++] = code;
    }
    busy = 0;
    RUN_RETURN;
}

void dev_start(const int32_t *keys, int32_t n) {
    join();
    free(pending);
    free(codes);
    pending = malloc((n > 0 ? (size_t)n : 1) * sizeof *pending);
    codes = malloc((n > 0 ? (size_t)n : 1) * sizeof *codes);
    memcpy(pending, keys, (size_t)n * sizeof *keys);
    pending_n = n;
    codes_n = 0;
    busy = 1;
    start();
}

int32_t dev_busy(void) { return busy; }

int32_t dev_take(int32_t *out, int32_t cap) {
    join();
    int32_t n = codes_n < cap ? codes_n : cap;
    memcpy(out, codes, (size_t)n * sizeof *out);
    return n;
}
