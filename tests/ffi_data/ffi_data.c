#include <string.h>

#include "ffi_data.h"

int64_t fd_sum_i32(const int32_t *xs, size_t n) { int64_t t = 0; for (size_t i = 0; i < n; i++) t += xs[i]; return t; }
double fd_sum_f64(const double *xs, size_t n) { double t = 0; for (size_t i = 0; i < n; i++) t += xs[i]; return t; }
void fd_scale_i16(int16_t *xs, size_t n, int16_t k) { for (size_t i = 0; i < n; i++) xs[i] = (int16_t)(xs[i] * k); }
void fd_fill_u8(uint8_t *xs, size_t n, uint8_t v) { for (size_t i = 0; i < n; i++) xs[i] = v; }
void fd_copy_f32(float *dst, const float *src, size_t n) { for (size_t i = 0; i < n; i++) dst[i] = src[i] * 2.0f; }
int64_t fd_is_null(const int64_t *xs, size_t n) { (void)n; return xs == NULL; }
int64_t fd_count_true(const bool *xs, size_t n) { int64_t t = 0; for (size_t i = 0; i < n; i++) t += xs[i]; return t; }
static const int32_t *kept;
static size_t kept_n;
void fd_keep(const int32_t *xs, size_t n) { kept = xs; kept_n = n; }
int64_t fd_kept_sum(void) { return fd_sum_i32(kept, kept_n); }
static const void *kept_any;
static size_t kept_any_n;
static double (*kept_total)(void);
#define KEEP(name, type) \
    static double total_##name(void) { double t = 0; for (size_t i = 0; i < kept_any_n; i++) t += (double)((const type *)kept_any)[i]; return t; } \
    void fd_keep_##name(const type *xs, size_t n) { kept_any = xs; kept_any_n = n; kept_total = total_##name; }
KEEP(i8, int8_t)
KEEP(i16, int16_t)
KEEP(i64, int64_t)
KEEP(u8, uint8_t)
KEEP(u16, uint16_t)
KEEP(u32, uint32_t)
KEEP(u64, uint64_t)
KEEP(f32, float)
KEEP(f64, double)
KEEP(bool, _Bool)
double fd_kept_total(void) { return kept_total(); }

#define RAW_INT(name, type) \
    int64_t fd_raw_##name(const type *in, type *out, size_t n) { \
        if (n > 0) out[0] = (type)100; \
        return n > 0 ? (int64_t)in[0] : -1; \
    }
RAW_INT(i8, int8_t)
RAW_INT(i16, int16_t)
RAW_INT(i32, int32_t)
RAW_INT(i64, int64_t)
RAW_INT(u8, uint8_t)
RAW_INT(u16, uint16_t)
RAW_INT(u32, uint32_t)
RAW_INT(u64, uint64_t)
double fd_raw_f32(const float *in, float *out, size_t n) {
    if (n > 0) out[0] = 100.0f;
    return n > 0 ? (double)in[0] : -1.0;
}
double fd_raw_f64(const double *in, double *out, size_t n) {
    if (n > 0) out[0] = 100.0;
    return n > 0 ? in[0] : -1.0;
}
int64_t fd_raw_bool(const bool *in, bool *out, size_t n) {
    if (n > 0) out[0] = false;
    return n > 0 ? (in[0] ? 1 : 0) : -1;
}
int64_t fd_raw_mut_first_i32(int32_t *out, const int32_t *in, size_t n) {
    if (n > 0) out[0] = 100;
    return n > 0 ? (int64_t)in[0] : -1;
}
int64_t fd_raw_two_reads_i32(const int32_t *a, const int32_t *b, int32_t *out, size_t n) {
    if (n > 0) out[0] = 100;
    return n > 0 ? (int64_t)a[0] * 10 + (int64_t)b[0] : -1;
}
int64_t fd_raw_mut_first_two_reads_i32(int32_t *out, const int32_t *a, const int32_t *b, size_t n) {
    if (n > 0) out[0] = 100;
    return n > 0 ? (int64_t)a[0] * 10 + (int64_t)b[0] : -1;
}
int64_t fd_raw_void_read_i32(const void *in, int32_t *out, size_t n) {
    if (n > 0) out[0] = 100;
    return n > 0 ? (int64_t)((const int32_t *)in)[0] : -1;
}
int64_t fd_raw_void_both_i32(const void *in, void *out, size_t n) {
    if (n > 0) ((int32_t *)out)[0] = 100;
    return n > 0 ? (int64_t)((const int32_t *)in)[0] : -1;
}
int64_t fd_raw_with_cstr(const char *tag, const int32_t *in, int32_t *out, size_t n) {
    if (n > 0) out[0] = 100;
    return (int64_t)strlen(tag) * 1000 + (n > 0 ? (int64_t)in[0] : -1);
}
int64_t fd_buf_addr_const(const void *xs) { return (int64_t)(uintptr_t)xs; }
int64_t fd_buf_addr_mut_i32(int32_t *xs, size_t n) {
    if (n > 0) xs[0] = 42;
    return (int64_t)(uintptr_t)xs;
}
int64_t fd_buf_addr_disjoint_i32(const int32_t *in, int32_t *out, size_t n) {
    if (n > 0) out[0] = in[0] + 50;
    return (int64_t)(uintptr_t)out;
}
int64_t fd_buf_same_const_addr(const void *a, const void *b) { return a == b ? 1 : 0; }

Vec2i fd_v2_add(Vec2i a, Vec2i b) { Vec2i r = { a.x + b.x, a.y + b.y }; return r; }
Vec3f fd_v3_scale(Vec3f v, float k) { Vec3f r = { v.x * k, v.y * k, v.z * k }; return r; }
Mixed fd_mixed_bump(Mixed m) { m.d += 0.5; m.n += 1; m.flag = !m.flag; return m; }
Big fd_big_sum(Big a, Big b) { Big r = { a.a + b.a, a.b + b.b, a.c + b.c, a.id * 1000 + b.id }; return r; }
Tiny fd_tiny_swap(Tiny t) { Tiny r = { t.b, t.a }; return r; }
Rect fd_rect_grow(Rect r, int32_t d) { r.min.x -= d; r.min.y -= d; r.max.x += d; r.max.y += d; return r; }
Padded fd_padded_next(Padded p) { Padded r = { (uint8_t)(p.tag + 1), p.value * 2, (int16_t)(p.code - 1) }; return r; }
const char *fd_greeting(void) { return "hello"; }
int64_t fd_named_len(Named p) { return p.name ? (int64_t)strlen(p.name) * 100 + p.len : -p.len; }
double fd_mix_args(int64_t a, Vec3f v, double d, Mixed m, int32_t n) { return a + v.x + v.y + v.z + d + m.d + m.n + m.flag + n; }
int64_t fd_spill(int64_t a, int64_t b, int64_t c, int64_t d, int64_t e, Vec2i p, Vec2i q, int64_t f) { return a + b + c + d + e + p.x * 10 + p.y * 100 + q.x * 1000 + q.y * 10000 + f * 100000; }
int64_t fd_spill16(int64_t a, int64_t b, int64_t c, int64_t d, int64_t e, int64_t f, int64_t g, Mixed m, int64_t h) { return a + b + c + d + e + f + g + (int64_t)(m.d * 10) + m.n * 100 + m.flag * 1000 + h * 10000; }
double fd_float_spill(double a, double b, double c, double d, double e, double f, Vec3f v, double g) { return a + b + c + d + e + f + v.x * 10 + v.y * 100 + v.z * 1000 + g * 10000; }

int64_t fd_bits(Bits b) { return b.a; }
int64_t fd_arr(Arr a) { return a.xs[0]; }
int64_t fd_un(Un u) { return u.u.i; }
