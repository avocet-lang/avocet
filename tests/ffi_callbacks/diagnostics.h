/* Week 92 FFI-7 and FFI-9: C APIs that `check` diagnoses. */
#include <stddef.h>
#include <stdint.h>

/* No `void *` user data next to the callback. */
void dx_no_context(int32_t (*f)(int32_t x));
/* The callback takes `void *` first and last: the user data position is ambiguous. */
void dx_ambiguous(void (*f)(void *a, void *b), void *ud);
/* A callback parameter that cannot cross into an Avocet function. */
void dx_size(void (*f)(void *ud, size_t n), void *ud);
/* Variadic. */
int dx_printf(const char *fmt, ...);
void dx_ok(void (*f)(void *ud, int32_t x), void *ud);
/* C++ declarations: the C++ ABI. */
int dx_ref(int &x);
namespace dx { int dx_scoped(int x); }
