#include "ffi_callbacks.h"

#ifdef _WIN32
#include <windows.h>
typedef HANDLE fc_thread;
#define FC_THREAD_FN DWORD WINAPI
static void fc_start(fc_thread *t, LPTHREAD_START_ROUTINE f) { *t = CreateThread(NULL, 0, f, NULL, 0, NULL); }
static void fc_join(fc_thread t) { WaitForSingleObject(t, INFINITE); CloseHandle(t); }
#define FC_THREAD_RETURN return 0
#define FC_THREAD_ARG LPVOID unused
#else
#include <pthread.h>
typedef pthread_t fc_thread;
#define FC_THREAD_FN void *
static void fc_start(fc_thread *t, void *(*f)(void *)) { pthread_create(t, NULL, f, NULL); }
static void fc_join(fc_thread t) { pthread_join(t, NULL); }
#define FC_THREAD_RETURN return NULL
#define FC_THREAD_ARG void *unused
#endif

int32_t fc_each(const int32_t *xs, size_t n, int32_t (*visit)(void *ud, int32_t x), void *ud) {
    int32_t total = 0;
    for (size_t i = 0; i < n; i++) total += visit(ud, xs[i]);
    return total;
}

double fc_fold(void *ud, double (*step)(double acc, float x, void *ud), double init, int32_t count) {
    double acc = init;
    for (int32_t i = 1; i <= count; i++) acc = step(acc, (float)i * 0.5f, ud);
    return acc;
}

void fc_words(void (*emit)(void *ud, const char *word, bool last), void *ud) {
    emit(ud, "alpha", false);
    emit(ud, "beta", false);
    emit(ud, "gamma", true);
}

int64_t fc_pair(int64_t (*combine)(void *a, int64_t x, void *b), void *ud, int64_t x) {
    return combine(NULL, x, ud) + combine(NULL, x * 10, ud);
}

int64_t fc_invoke(int64_t (*callback)(void *, int64_t), void *context, int64_t value) {
    return callback(context, value) + 1;
}

uint8_t fc_bytes(uint8_t (*map)(void *ud, uint8_t b, int16_t k), void *ud, uint8_t b) {
    return map(ud, b, -3);
}

static fc_handler handler_fn;
static void *handler_ud;
static int32_t fire_first, fire_count;

void fc_set_handler(fc_handler handler, void *ud) {
    handler_fn = handler;
    handler_ud = ud;
}

void fc_fire(int32_t event) {
    if (handler_fn) handler_fn(handler_ud, event);
}

static FC_THREAD_FN fire_thread(FC_THREAD_ARG) {
    (void)unused;
    for (int32_t i = 0; i < fire_count; i++) fc_fire(fire_first + i);
    FC_THREAD_RETURN;
}

void fc_fire_from_thread(int32_t first, int32_t count) {
    fire_first = first;
    fire_count = count;
    fc_thread t;
    fc_start(&t, fire_thread);
    fc_join(t);
}

static fc_query query_fn;
static void *query_ud;
static int32_t ask_x, ask_answer;
static fc_thread ask_thread;

void fc_set_query(fc_query query, void *ud) {
    query_fn = query;
    query_ud = ud;
}

int32_t fc_ask(int32_t x) { return query_fn ? query_fn(x, query_ud) : -1; }

static FC_THREAD_FN asker(FC_THREAD_ARG) {
    (void)unused;
    ask_answer = fc_ask(ask_x);
    FC_THREAD_RETURN;
}

void fc_ask_from_thread(int32_t x) {
    ask_x = x;
    fc_start(&ask_thread, asker);
}

int32_t fc_ask_join(void) {
    fc_join(ask_thread);
    return ask_answer;
}
