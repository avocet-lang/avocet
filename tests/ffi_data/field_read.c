#include "field_read.h"
static FieldChild child = { 42 };
static FieldValues values = { -128, 255, -32768, 65535, (-2147483647 - 1), 4294967295U, (-9223372036854775807LL - 1), 18446744073709551615ULL, 1.5f, 2.25, 1, &child, 0 };
static FieldValues maximum = { 127, 0, 32767, 0, 2147483647, 0, 9223372036854775807LL, 0, -1.5f, -2.25, 0, 0, &child };
FieldValues *field_values(void) { return &values; }
FieldValues *field_values_max(void) { return &maximum; }
void field_change(void) { values.e = 123; }
