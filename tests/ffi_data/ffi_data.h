/* Week 91 test library: lists (FFI-5) and by-value structs (FFI-6) across the C ABI. */
#ifndef AVOCET_FFI_DATA_H
#define AVOCET_FFI_DATA_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#ifdef _WIN32
#define FD_API __declspec(dllexport)
#else
#define FD_API
#endif

/* FFI-5: lists. `const T *` takes `[T]`, `T *` takes `mut [T]`. */
FD_API int64_t fd_sum_i32(const int32_t *xs, size_t n);
FD_API double fd_sum_f64(const double *xs, size_t n);
FD_API void fd_scale_i16(int16_t *xs, size_t n, int16_t k);
FD_API void fd_fill_u8(uint8_t *xs, size_t n, uint8_t v);
FD_API void fd_copy_f32(float *dst, const float *src, size_t n);
FD_API int64_t fd_is_null(const int64_t *xs, size_t n);
FD_API int64_t fd_count_true(const bool *xs, size_t n);
/* Keeps `xs` past the call: valid only while the caller holds an `ffi.pin` guard. */
FD_API void fd_keep(const int32_t *xs, size_t n);
FD_API int64_t fd_kept_sum(void);
/* The same for the other element types: `fd_kept_total` sums what the last one kept. */
FD_API void fd_keep_i8(const int8_t *xs, size_t n);
FD_API void fd_keep_i16(const int16_t *xs, size_t n);
FD_API void fd_keep_i64(const int64_t *xs, size_t n);
FD_API void fd_keep_u8(const uint8_t *xs, size_t n);
FD_API void fd_keep_u16(const uint16_t *xs, size_t n);
FD_API void fd_keep_u32(const uint32_t *xs, size_t n);
FD_API void fd_keep_u64(const uint64_t *xs, size_t n);
FD_API void fd_keep_f32(const float *xs, size_t n);
FD_API void fd_keep_f64(const double *xs, size_t n);
FD_API void fd_keep_bool(const bool *xs, size_t n);
FD_API double fd_kept_total(void);

/* Hotfix 11p: same variable passed to read-only and `mut` list parameters. */
FD_API int64_t fd_raw_i8(const int8_t *in, int8_t *out, size_t n);
FD_API int64_t fd_raw_i16(const int16_t *in, int16_t *out, size_t n);
FD_API int64_t fd_raw_i32(const int32_t *in, int32_t *out, size_t n);
FD_API int64_t fd_raw_i64(const int64_t *in, int64_t *out, size_t n);
FD_API int64_t fd_raw_u8(const uint8_t *in, uint8_t *out, size_t n);
FD_API int64_t fd_raw_u16(const uint16_t *in, uint16_t *out, size_t n);
FD_API int64_t fd_raw_u32(const uint32_t *in, uint32_t *out, size_t n);
FD_API int64_t fd_raw_u64(const uint64_t *in, uint64_t *out, size_t n);
FD_API double fd_raw_f32(const float *in, float *out, size_t n);
FD_API double fd_raw_f64(const double *in, double *out, size_t n);
FD_API int64_t fd_raw_bool(const bool *in, bool *out, size_t n);
FD_API int64_t fd_raw_mut_first_i32(int32_t *out, const int32_t *in, size_t n);
FD_API int64_t fd_raw_two_reads_i32(const int32_t *a, const int32_t *b, int32_t *out, size_t n);
FD_API int64_t fd_raw_mut_first_two_reads_i32(int32_t *out, const int32_t *a, const int32_t *b, size_t n);
FD_API int64_t fd_raw_void_read_i32(const void *in, int32_t *out, size_t n);
FD_API int64_t fd_raw_void_both_i32(const void *in, void *out, size_t n);
FD_API int64_t fd_raw_with_cstr(const char *tag, const int32_t *in, int32_t *out, size_t n);
FD_API int64_t fd_buf_addr_const(const void *xs);
FD_API int64_t fd_buf_addr_mut_i32(int32_t *xs, size_t n);
FD_API int64_t fd_buf_addr_disjoint_i32(const int32_t *in, int32_t *out, size_t n);
FD_API int64_t fd_buf_same_const_addr(const void *a, const void *b);

/* FFI-6: structs passed and returned by value. */
typedef struct { int32_t x, y; } Vec2i;            /* 8 bytes, integers */
typedef struct { float x, y, z; } Vec3f;           /* 12 bytes, floats only */
typedef struct { double d; int32_t n; uint8_t flag; } Mixed; /* 16 bytes, mixed */
typedef struct { double a, b, c; int64_t id; } Big; /* 32 bytes, in memory */
typedef struct { uint8_t a, b; } Tiny;             /* 2 bytes */
typedef struct Rect { Vec2i min; Vec2i max; } Rect; /* nested */
typedef struct { const char *name; int32_t len; } Named; /* pointer member */
typedef struct { uint8_t tag; double value; int16_t code; } Padded; /* inner padding */

FD_API Vec2i fd_v2_add(Vec2i a, Vec2i b);
FD_API Vec3f fd_v3_scale(Vec3f v, float k);
FD_API Mixed fd_mixed_bump(Mixed m);
FD_API Big fd_big_sum(Big a, Big b);
FD_API Tiny fd_tiny_swap(Tiny t);
FD_API Rect fd_rect_grow(Rect r, int32_t d);
FD_API Padded fd_padded_next(Padded p);
FD_API const char *fd_greeting(void);
FD_API int64_t fd_named_len(Named p);
/* Mixed scalar and struct arguments, and arguments past the argument registers. */
FD_API double fd_mix_args(int64_t a, Vec3f v, double d, Mixed m, int32_t n);
FD_API int64_t fd_spill(int64_t a, int64_t b, int64_t c, int64_t d, int64_t e, Vec2i p, Vec2i q, int64_t f);
FD_API int64_t fd_spill16(int64_t a, int64_t b, int64_t c, int64_t d, int64_t e, int64_t f, int64_t g, Mixed m, int64_t h);
FD_API double fd_float_spill(double a, double b, double c, double d, double e, double f, Vec3f v, double g);

/* Members that cannot cross by value: diagnosed. */
typedef struct { unsigned a : 3; unsigned b : 5; } Bits;
typedef struct { int32_t xs[4]; } Arr;
typedef struct { union { int32_t i; float f; } u; } Un;
FD_API int64_t fd_bits(Bits b);
FD_API int64_t fd_arr(Arr a);
FD_API int64_t fd_un(Un u);

#endif
