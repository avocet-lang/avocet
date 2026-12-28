typedef signed char field_i8;
typedef unsigned char field_u8;
typedef short field_i16;
typedef unsigned short field_u16;
typedef int field_i32;
typedef unsigned int field_u32;
typedef long long field_i64;
typedef unsigned long long field_u64;
typedef struct FieldChild { field_i32 value; } FieldChild;
typedef struct FieldValues {
    field_i8 a; field_u8 b; field_i16 c; field_u16 d;
    field_i32 e; field_u32 f; field_i64 g; field_u64 h;
    float x; double y; _Bool flag;
    FieldChild *child; FieldChild *missing;
} FieldValues;
FieldValues *field_values(void);
FieldValues *field_values_max(void);
void field_change(void);
