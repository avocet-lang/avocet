---
title: 구조적 동등 비교의 MIR 비교 함수 생성
id: DESIGN-FE-003
type: design
status: active
implementation: complete
since: v0.1.7
last-reviewed: 2026-12-25
related: [RFC-0019, ADR-0021, ADR-0024, DESIGN-MIR-004, DESIGN-MIR-001, DESIGN-MEM-002, DESIGN-MEM-006, DESIGN-CG-004, DESIGN-CG-007, DESIGN-FE-001]
---

# 구조적 동등 비교의 MIR 비교 함수 생성

## Overview

[RFC-0019](../../rfcs/0019-structural-value-comparison.md)의 `==`와 `!=`를 구현하는 방법을 정한다. 비교 의미와 `ValueEqPlan`의 형태는 [ValueEqPlan 설계](../mir/value-equality-plan.md)(DESIGN-MIR-004)를 따르며, 이 문서는 그 계약을 반복하지 않는다.

이 설계는 concrete plan을 MIR 단계에서 **비교 함수(equality glue)** 로 바꾼다. 비교 함수는 concrete 타입마다 하나씩 생성하는 일반 MIR 함수다. 구조 비교 위치는 그 함수의 호출이 된다. Cranelift, LLVM, WASM은 비교 알고리즘을 따로 갖지 않고, 이미 지원하는 field·원소·variant 접근, 분기, 반복과 호출을 코드 생성한다.

```text
HIR ValueEqRequirement ─단형화→ concrete ValueEqPlan (DESIGN-MIR-004)
        │
        ▼  avocet-mir: value_eq_glue (tree MIR 함수 생성)
fn __eq$Point$<hash>(a: Point, b: Point) -> bool { 선언 순서 field 비교 }
        │
        ▼  CFG builder
_t = __eq$Point$<hash>(a, b)          // 구조 비교
_t = Binary(Eq, x, y)                 // scalar·identity 비교
        │
        ▼  일반 CFG 코드 생성(비교 전용 코드 없음, Map 순회만 primitive)
Cranelift JIT/AOT · LLVM Release · WASM
```

### 도입 전 구현 진단 (커밋 `31fe911` 기준)

이 설계를 승인한 근거다. 진단한 코드는 이 설계의 구현으로 제거했다.

- **Plan은 재귀 구조였지만 소비 코드는 재귀 합성이 아니었다.** backend 소비 함수는 child kind 중 일부만 match했다. 새 중첩 조합마다 소비 함수에 새 match arm이 필요했다.
- **같은 알고리즘이 세 번 구현되고, 지원 판정이 다섯 곳에 있었다.**

| 위치 | 구조 비교 코드 | 약 |
| --- | --- | --- |
| Cranelift `jit.rs` | `emit_boxed_eq`, `emit_tagged_eq`, `emit_scalar_aggregate_eq`, `emit_list_aggregate_eq`, `emit_enum_plan_eq`, `emit_scalar_map_eq`, `list_eq_kind`, plan 형태별 분기, `jit_ownership`·`jit_contracts`의 지원 판정 | 980줄 |
| MLIR `lower.rs` | plan을 JSON 문자열 속성으로 직렬화하는 `avocet.value_eq_{list,aggregate,list_composite,map,variant}` 5개 op | 270줄 |
| LLVM `llvm_lower.rs` | JSON 역직렬화와 `emit_aggregate_eq_node` 등 5개 emitter | 970줄 |
| LLVM 선택 `native_release.rs` | `variant_eq_*_supported`, 5개 op의 JSON 재해석 | 200줄 |
| WASM `wasm_emit.rs` | `emit_aggregate_eq_node`, 타입 기반 `emit_value_eq`, `emit_payload_eq` | 250줄 |
| Runtime `core.rs` | `avocet_list_eq`의 정수 `kind` 해독 | 150줄 |
| HIR `value_eq.rs` | `validate_current_lowering` 허용 목록, `sequence_eq_kind` | 355줄 |

- **두 비교 경로가 공존해 backend 결과가 달랐다.** plan이 없는 위치의 타입 기반 경로는 Record·Tuple·Enum payload를 주소로 비교했다.

| 식 | 기대 | Cranelift JIT·Debug AOT | 실제 LLVM Release | WASM |
| --- | --- | --- | --- | --- |
| `Some(mk(1)) == Some(mk(1))` (`Flat?`) | `true` | `false` | `true` | 진단 |
| `Ok(mk(1)) == Ok(mk(1))` (`Result<Flat, str>`) | `true` | `false` | `true` | 진단 |
| `Holder.Maybe(Some(mk(1)))` 두 값 | `true` | `false` | `true` | 진단 |
| `requires a == b` (`Flat?`) | 통과 | contract trap | — | — |

- **RFC상 비교 가능한 타입을 `E4001`로 거부했다.** `[S?]`, `S??`, `(i64, [i64])`, List field를 가진 Record가 해당한다.
- **plan을 span으로 전달했다.** CFG는 plan을 `MirCfgBody.value_eq_plans: HashMap<ByteSpan, ValueEqPlan>`로 평탄화했고, backend는 명령의 span으로 찾았다. 파일과 인스턴스를 구분하지 않는 key였고, 충돌하면 조용히 덮어썼다.

근본 원인은 소비 위치가 backend 코드 생성기였다는 점이다. 그래서 재귀가 plan graph가 아니라 고정된 kind 쌍 위에서 일어났고, 지원 판정을 여러 곳에서 맞춰야 했다.

## Goals and Non-goals

**목표**

- plan graph를 한 곳(MIR)에서 재귀 합성해, 새 중첩 조합에 코드를 추가하지 않고도 RFC-0019의 모든 비교 가능 타입을 지원한다.
- backend는 비교 전용 로직 없이 일반 MIR 코드 생성만 사용한다. Map 순회·lookup과 scalar leaf 비교만 예외다.
- span-keyed plan table과 plan JSON 직렬화를 없애고, 비교 명령이 비교 방법을 직접 가리키게 한다.
- runtime reflection이나 동적 plan 해석 없이 concrete 타입별 정적 코드를 만든다.
- 언어가 지원하는 재귀 타입의 값을 native stack 깊이와 무관하게 비교한다.
- 기존 테스트와 RFC-0019 의미·완료 조건을 유지한다.

**범위 밖**

- 비교 의미, plan 형태, 비교 가능성 규칙의 변경. 이는 DESIGN-MIR-004와 RFC-0019를 따른다.
- 복합 타입 순서 비교, 사용자 정의 비교와 Map key 타입 확장.
- 언어가 아직 지원하지 않는 재귀 형태(상호 재귀 Record, 재귀 Enum 등)의 비교.

## Requirements

- [RFC-0019](../../rfcs/0019-structural-value-comparison.md): 좌→우 한 번 평가, 선언·index 순서, 활성 payload만 관찰, IEEE scalar, 첫 불일치 종료, 무복제·무RC 변경·무COW 분리, Map borrowed lookup, `x == x` 상수 접기 금지, 재귀 값의 명시적 work stack과 임의 깊이 제한 금지.
- [ADR-0021](../../adr/0021-structural-value-equality.md): 모든 backend가 같은 concrete plan을 따른다.
- [Perceus](../memory/perceus.md): borrowed 매개변수와 borrowed local에는 `dup`/`drop`을 넣지 않는다.
- [영속 객체 캐시](../codegen/object-cache.md): 생성 함수는 결정적인 이름과 본문을 가져 함수 단위 재사용이 가능해야 한다.

## Design Principles

- **재귀는 plan graph에서 한 번만 한다.** 생성기는 plan node kind마다 규칙을 하나씩 가진다. child는 scalar 비교, 작은 scalar aggregate의 inline field 비교, 또는 child 타입의 비교 함수 호출로 소비한다. node kind 쌍을 열거하지 않는다.
- **레이아웃은 기존 MIR 접근이 책임진다.** Field·Index place, `match` pattern binding, List `len`이 backend별 레이아웃을 이미 숨긴다. 비교 함수는 offset, stride, niche를 알지 못한다.
- **backend 특수 처리는 ABI가 요구할 때만 둔다.** Map 순회·lookup, scalar leaf 비교와 `x == none`의 tag 판정만 backend primitive다.
- **특수화는 측정 뒤에 한다.** 범용 경로를 먼저 완성하고, 측정에서 필요가 확인된 경우에만 특수화한다([Performance Considerations](#performance-considerations)).

## Invariants

1. user code의 CFG에서 `==`/`!=`는 두 형태뿐이다. 피연산자가 primitive 비교 타입(`has_primitive_equality`)이면 `Binary(Eq|Ne)`, 그 밖에는 비교 함수 호출이다. `Ne`는 같은 호출 결과의 `Not`이다. `x == none`은 예외로 tag만 읽는 `Binary`다. backend는 비교 방법을 결정하려고 plan이나 span을 찾지 않는다.
2. 비교 함수 `__eq$<mangle(T)>$<fnv64(T)>`는 concrete 타입 `T` 하나에 대응한다. 이름은 `T`의 타입 문자열만으로 정해지므로 모든 모듈과 빌드에서 같다. 같은 프로그램의 같은 `T`는 하나의 함수를 공유한다.
3. 비교 함수는 `is_pub = false`, `inline` hint, 두 `Borrowed` 매개변수를 갖는다. 본문의 field·원소·payload 읽기는 borrowed local 또는 place operand만 쓴다. 그래서 Perceus는 `dup`/`drop`, allocation이나 COW 분리를 넣지 않는다. 예외는 [여러 재귀 field](#재귀-record)의 work stack 객체 하나뿐이며, 이때도 비교하는 값에는 `dup`/`drop`이 없다.
4. 본문은 plan의 비교 순서를 그대로 따른다. Record/Tuple은 선언 순서, List는 길이 뒤 index 순서, Variant는 tag 뒤 활성 payload만 비교하며, 첫 불일치에서 `false`를 반환한다. 비활성 payload, padding과 주소는 읽지 않는다.
5. 피연산자 평가는 호출 전 caller에서 끝난다. 각 피연산자는 평가 시점의 값을 유지한다([피연산자의 값](../mir/optimization-pipeline.md#피연산자의-값)). 비교 함수는 입력을 바꾸지 않고, trap은 List index의 경계 검사에서만 이론상 가능하지만 길이를 먼저 확인하므로 실행되지 않는다.
6. `E4001`은 RFC상 비교 불가능한 타입과 언어가 지원하지 않는 재귀 형태에만 쓴다. target이 primitive를 지원하지 않는 경우는 target을 밝힌 `E4017`이다.
7. native stack 깊이는 정적 타입 깊이에만 비례한다. 재귀 Record의 비교 함수는 자신을 호출하지 않고 반복문으로 값을 따라간다.

## Data Structures

- **생성 함수.** 비교 함수는 `MirProgram.functions` 끝에 일반 `MirFn`으로 추가된다. 본문은 tree MIR이며 CFG는 user 함수와 같은 `CfgLoweringContext::build_fn_cfg`로 만든다.
- **`Generator`** ([`value_eq_glue.rs`](../../../crates/avocet-mir/src/value_eq_glue.rs)): 함수 이름 → `FnId` 표와 생성 대기열. `FnId`는 기존 함수 뒤에 요청 순서로 붙는다.
- **`LocalInfo { borrowed: true, is_mut: true }` (cursor).** 재귀 Record 비교의 현재 위치다. CFG builder가 `borrowed_locals`에 넣으므로 Perceus가 대입에 `dup`/`drop`을 넣지 않는다. 생성 코드만 이 조합을 쓴다.
- **`has_primitive_equality(ty)`** ([`value_eq.rs`](../../../crates/avocet-hir/src/value_eq.rs)): 정수·float·bool·str·unit·`Id<T>`·`Duration`·`Instant`·`ffi.Ptr`과, `none`이 0 word인 niche Optional `Id<T>?`·`ffi.Ptr?`. 모든 backend가 `Binary`로 비교한다.
- **MLIR op.**
  - `avocet.map_eq`: 두 Map operand, `value_kind`(`i8`…`i64`, `f32`, `f64`, `str`, `unit`, `id`) 또는 `value_fn`(value 비교 함수 이름) 문자열 속성과 `negate`. JSON이 없다.
  - `avocet.none_eq`: Optional operand 하나(`x == none`·`none == x` 모두 동일, 계약식 포함), `two_word`, `negate`. LLVM은 `icmp eq ptr v, null` 또는 2-word `Id<T>?`의 `icmp eq i128 v, 0`, WASM은 `i32.eqz` 또는 두 word 0 판정이다.
- **제거:** `MirCfgBody.value_eq_plans`, 5개 `avocet.value_eq_*` op와 `avocet.wasm_eq`, plan JSON, `sequence_eq_kind`, `list_eq_kind`, backend별 구조 비교 emitter와 지원 판정 cascade.
- **유지:** HIR `ValueEqRequirement`, `ValueEqPlan`, tree MIR의 `Binary { value_eq_plan, value_eq_requirement }`, 증분 fingerprint 입력.

## Algorithms

### 생성 시점

[`lower_with_imports`](../../../crates/avocet-mir/src/lib.rs)에서 tree 인라인과 단형화 뒤, imported generic 호출 재작성과 CFG 재생성 앞에서 `run_value_eq_glue_pass`를 실행한다. 이때 모든 plan은 concrete다. 증분 경로 `lower_module_mir`도 같은 함수를 거친다.

1. 패스는 함수·impl method·test 본문의 `Binary { value_eq_plan }`과 contract 식의 비교를 모아, root가 `Function` lowering인 타입을 요청한다. contract의 generic template 비교는 유효한 plan이 있는 concrete 타입만 요청한다.
2. 대기열이 빌 때까지 비교 함수 본문을 만든다. child가 새 타입을 요청하면 대기열에 추가된다. 같은 이름의 함수가 이미 있으면 만들지 않는다.
3. CFG builder는 `Binary`의 root가 `Function` lowering이면 `eq_function_name(T)`의 함수를 찾아 `Call`을 내고, `Ne`이면 `Not`을 덧붙인다. 피연산자는 그 전에 좌→우로 lower한다.
4. contract는 HIR 식으로 남는다. Cranelift `jit_contracts`와 MLIR contract lowering은 같은 `visit_contract_equalities` 판정으로 같은 비교 함수를 호출한다. 그래서 `requires`/`ensures`도 본문과 같은 비교 의미를 쓴다.

### plan node별 본문 규칙

| Plan node | 본문 |
| --- | --- |
| `ScalarEq`, `IdentityEq` | `Binary(Eq)`. IEEE float, `str_eq`, `Id`의 두 identity word 비교는 기존 scalar lowering이다. unit은 `true`다. |
| `RecordEq` / `TupleEq` | 선언 순서로 `a.f == b.f`의 `and` 연쇄. 첫 불일치에서 끝난다. |
| `VariantEq` | `match (a, b)` 형태의 중첩 `match`. 같은 variant의 payload를 borrowed binding으로 꺼내 비교하고, 다른 variant는 `false`다. Optional·Result·Enum과 niche·boxed 표현 차이는 기존 pattern lowering이 처리한다. |
| `SequenceEq` | `n = a.len`; `n != b.len`이면 `false`; `while i < n`에서 `a[i]`, `b[i]`를 borrowed local로 읽어 비교한다. |
| `MapEq` | Map 비교 primitive `Binary(Eq)` 하나. value가 함수 lowering이면 value 타입의 비교 함수를 요청한다. |

child 비교 규칙은 셋이다.

- child가 primitive면 `Binary(Eq)`를 직접 쓴다.
- child가 primitive part만 8개 이하인 Record/Tuple이면 field 비교를 그 자리에 펼친다. Cranelift는 호출을 inline하지 않으므로 `[Flat]` 같은 List의 원소마다 호출이 생기는 것을 막는다.
- 그 밖에는 child 타입의 비교 함수를 호출한다.

이 규칙만으로 `[S?]`, `S??`, `(i64, [i64])`, List field Record, `Map<_, [[Record]]>` 같은 임의 중첩이 추가 코드 없이 합성된다.

### 재귀 Record

언어가 지원하는 재귀는 Record가 자신을 `T?` field로 직접 담는 형태뿐이다. plan builder는 `in_progress`로 순환을 닫는다. `validate_current_lowering`은 활성 순환이 정확히 `[Record, Record?]` 두 node일 때(어느 쪽에서 시작하든)만 허용하고, 상호 재귀 등 다른 순환은 `E4001`로 거부한다. `self_recursive_fields(record)`가 그런 field의 index를 준다.

비교 함수는 자신을 호출하지 않는다. 두 cursor `x`, `y`가 현재 node를 가리키고, 매 단계는 다음을 한다.

1. 재귀가 아닌 field를 선언 순서로 비교하고, 불일치면 `false`.
2. 재귀 field마다 `x.f`와 `y.f`를 `match`한다. 한쪽만 `none`이면 `false`, 둘 다 `none`이면 다음 field로 간다.
3. **재귀 field가 하나:** 둘 다 `Some(p)`, `Some(q)`이면 `x = p; y = q`로 따라간다. 둘 다 `none`이면 `true`. cursor는 borrowed라 allocation과 RC 변경이 없다.
4. **재귀 field가 여럿:** 첫 field를 제외한 field의 `(p, q)`를 work stack `stack: [ffi.Ptr<T>]`의 이웃한 두 칸에 넣는다. 넣는 위치는 `top`이며, 이미 쓴 칸은 대입하고 넘치면 `push`한다. 첫 field는 따라가고, 끝나면 stack에서 꺼낸다. stack이 비면 `true`.

work stack의 원소 타입은 참조 계수 대상이 아닌 `ffi.Ptr<T>`다. 비교하는 두 값은 호출자가 비교가 끝날 때까지 소유하므로 그 안의 node를 가리키는 borrowed 참조는 항상 유효하다. Perceus는 참조 계수 대상이 아닌 지역에 옮기는 값을 `dup`하지 않고, stack 해제도 원소를 `drop`하지 않는다. 그래서 별도의 backend primitive가 필요 없다.

비교 순서는 깊이 우선 선언 순서다. 첫 불일치에서 바로 `false`를 반환한다.

## Interfaces and Contracts

- **HIR → MIR:** 변경 없다. `ValueEqRequirement`와 단형화 시 concrete plan 생성은 DESIGN-MIR-004를 따른다.
- **MIR → backend:** 구조 비교는 일반 `Call`이다. backend의 비교 전용 처리는 셋이다.
  - primitive `Binary`.
  - Map `Binary`: 순회 골격은 기존 것을 쓰고, value 비교는 primitive 비교 또는 `eq_function_name(V)` 호출 두 갈래다. Cranelift는 `map_equality_callees(cfg)`로 그 callee를 미리 선언하고, ownership 판정은 callee가 선언됐을 때만 Map 비교를 받는다.
  - `x == none`: `avocet.none_eq`.
- **지원 판정:** `validate_current_lowering`은 RFC상 비교 불가 타입, Map key 제약과 지원하지 않는 재귀 형태만 판정한다. backend별 조합 허용 목록은 없다. target primitive가 없을 때는 target 진단이다.
  - WASM Map equality: `E4017`. [`wasm_target_diagnostics`](../../../crates/avocet-mir/src/codegen_support.rs)가 plan에 `MapEq`가 있는 비교를 본문과 계약식의 원래 위치에서 보고한다. 비교 함수 안의 Map 비교는 따로 보고하지 않는다.
- **Release 혼합 실행:** 비교 함수는 일반 함수이므로 LLVM이 거절하면 그 함수만 Cranelift로 간다. RFC-0019대로 fallback은 LLVM 완료 근거가 아니다. LLVM은 비교 함수를 `define internal … inlinehint`(작은 함수는 `alwaysinline`)로 내고, Cranelift 호출자를 위한 word-ABI bridge는 기존 혼합 Release 구조를 따른다.
- **증분 캐시:** 이름은 타입 문자열만으로 정해지고, fingerprint는 본문의 field 이름·타입과 inline된 child field를 포함한다. 비교 구조가 바뀌면 비교 함수가 다시 컴파일되고, 무관한 편집은 객체를 재사용한다. 같은 소스는 같은 객체를 만든다. 호출자는 이름으로 부르므로 유효하다. 호출자의 fingerprint가 매개변수 타입의 layout을 포함하므로 그 타입의 field가 바뀌면 호출자도 다시 컴파일된다(기존 동작).

## Error Handling and Edge Cases

- `x == none`과 `none == x`(계약식 포함)는 plan 없이 tag만 읽고, `none == none`은 상수 `true`로 접는다.
- 문자열 순회 변수와 ASCII 한 글자 비교는 CFG builder가 바이트 비교로 바꾸므로 비교 함수를 만들지 않는다(DESIGN-MIR-004).
- 빈 Record, 빈 Tuple과 unit field는 비교 단계 없이 `true`다.
- 같은 주소, alias, COW 공유값도 본문을 실행한다. NaN 때문에 주소 단축은 금지된다.
- `Result` 비교는 양쪽 피연산자에서 `T`·`E`를 함께 추론한다(`Ok(1) == Err("e")`·`Err("e") == Ok(1)` → `Result<i64, str>`). 반대편 변형에 도달할 수 없는 `Ok(a) == Ok(b)`는 `Result<T, ()>`, `Err(a) == Err(b)`는 `Result<(), E>`로 비교한다.
- 비교 함수 생성에 필요한 plan은 HIR이 이미 검증했다. 진단은 원래 비교 위치의 span으로 보고한다.

## Backend-specific Considerations

| 항목 | 이유 | 위치 |
| --- | --- | --- |
| scalar leaf 비교 | IEEE `fcmp`, 정수 폭, `str_eq` runtime 호출, 두 word `Id`는 target별 명령이다. | 기존 `Binary` lowering |
| Field/Index/pattern 접근 | Record offset, List data·stride, LLVM stack-promoted List, WASM 32-bit 포인터, Optional niche와 boxed 표현 | 기존 일반 lowering |
| Map 순회·lookup | runtime iterator state, descriptor slot, borrowed lookup ABI | Cranelift `emit_map_eq`, LLVM `emit_map_eq`(`avocet.map_eq`), WASM은 `E4017` |
| `x == none` | Optional 표현이 target마다 다르다. | `avocet.none_eq`(LLVM·WASM), Cranelift 기존 tag 판정 |
| Cranelift List index | 비교 loop가 쓰는 일반 index | header의 `len`과 `data`를 inline load하고 경계 검사 후 원소를 직접 읽는다. 모든 List index에 적용된다. |

## Performance Considerations

같은 기계에서 HEAD(`52b2836`)와 비교했다. release 빌드 컴파일러로 만든 실행 파일이고, 5회 중 최솟값(ms)이다. Debug는 Cranelift AOT, Release는 실제 LLVM Release다(측정용 `main`은 `std.time` 때문에 Cranelift).

| Workload | HEAD Debug | 신규 Debug | HEAD Release | 신규 Release |
| --- | --- | --- | --- | --- |
| `[i64]` 1M원소 × 200회 | 402 | 223 | 447 | 68 |
| `[Flat]`(scalar Record) 200k × 100 | 87 | 87 | 84 | 79 |
| `[(i64, i64, f64)]` 200k × 100 | 77 | 86 | 82 | 77 |
| `[str]` 200k × 100 | 246 | 180 | 246 | 158 |

- Cranelift List index를 runtime 호출(`avocet_list_len`, `avocet_list_get`)에서 inline load로 바꾸기 전에는 신규 Debug가 1.6~2.6배 느렸다(1065/176/175/396). 그 원인은 원소마다 runtime 호출 네 번이었다.
- `[Flat]`과 Tuple은 작은 aggregate inline 규칙 덕분에 원소마다 호출이 없다.
- Tuple Debug는 HEAD보다 약 10% 느리다. 루프 counter의 overflow 검사와 경계 검사가 남은 비용이다. 특수화가 필요한 수준이 아니라고 판단해 범용 경로로 둔다.
- 재귀 Tree(2^20-1 node) 비교 10회(아래 work stack 변경 전): 신규 Debug 745, Release 655. 같은 비교를 사용자가 재귀 함수로 쓴 경우 Debug 815, Release 780이다. 단일 재귀 field의 200,000 깊이 chain은 native stack을 쓰지 않고 비교한다.
- 여러 재귀 field의 work stack을 `[T]` 두 개에서 `[ffi.Ptr<T>]` 하나로 바꾼 효과는 다음과 같다. 같은 방법으로 쟀고(5회 최솟값, ms), 작은 트리일수록 stack 객체의 비중이 커서 차이가 크다.

| Workload | 변경 전 Debug | 변경 후 Debug | 변경 전 Release | 변경 후 Release |
| --- | --- | --- | --- | --- |
| node 1개 × 5M회 | 378 | 206 | 340 | 183 |
| node 7개 × 2M회 | 426 | 203 | 390 | 184 |
| node 2^19-1개 × 20회 | 679 | 518 | 618 | 480 |

- runtime `avocet_list_eq`는 코드 생성이 더 이상 호출하지 않는다. 범용 경로가 측정에서 더 빠르므로 고속 경로로 남기지 않았다.

## Testing and Verification

- **기존 회귀 유지:**
  - [`lang6_llvm_eq_e2e.rs`](../../../crates/avocet-cli/tests/lang6_llvm_eq_e2e.rs)
  - [`value_eq_plan_tests.rs`](../../../crates/avocet-hir/tests/value_eq_plan_tests.rs)
  - [`value_eq_mir_tests.rs`](../../../crates/avocet-mir/tests/value_eq_mir_tests.rs)
  - [`wasm_wit_tests.rs`](../../../crates/avocet-codegen-mlir/tests/wasm_wit_tests.rs)
  - [`week97_llvm_pools_maps_e2e.rs`](../../../crates/avocet-cli/tests/week97_llvm_pools_maps_e2e.rs)
  - [`optional_time_values_e2e.rs`](../../../crates/avocet-cli/tests/optional_time_values_e2e.rs)
- **[`lang6_value_eq_functions_e2e.rs`](../../../crates/avocet-cli/tests/lang6_value_eq_functions_e2e.rs):**
  - [`value_eq_functions.avo`](../../../tests/llvm_values/value_eq_functions.avo): 도입 전 진단의 주소 비교 사례, `[S?]`, `S??`, List field Record 등을 Cranelift JIT(Strict Allocation Audit), Debug, 실제 LLVM Release(비교 함수 fallback 0, `define internal` + `inlinehint`/`alwaysinline`)와 WASM에서 실행한다.
  - 실패한 구조 `requires`가 모든 backend에서 trap한다.
  - [`value_eq_recursive.avo`](../../../tests/llvm_values/value_eq_recursive.avo): 200,000 깊이 재귀 값을 Debug·Release·WASM에서 비교하고, JIT에서는 얕은 값을 Strict Allocation Audit로 비교한다.
  - [`value_eq_composites.avo`](../../../tests/llvm_values/value_eq_composites.avo): 중첩 Record/Tuple의 위치별 불일치, 재사용한 메모리에 만든 padding 있는 값, List의 길이·첫·중간·마지막 불일치와 composite 원소, 재귀 field가 셋이거나 generic인 Record와 재귀 `requires`를 네 실행 경로에서 비교한다.
  - LLVM IR에 `memcmp`/`bcmp`가 없다.
  - [`value_eq_maps.avo`](../../../tests/llvm_values/value_eq_maps.avo): 삽입 순서, 크기·key·value 불일치, 삭제한 항목, key 부재와 저장된 `none`, NaN, 중첩 Map과 Map을 담은 타입, `Id<T>` value, COW 공유값을 네이티브 세 경로에서 비교한다. WASM은 본문·계약식·generic 비교 위치의 `E4017`을 확인한다.
  - [`value_eq_identities.avo`](../../../tests/llvm_values/value_eq_identities.avo): Pool·slot·generation이 다른 handle을 13개 형태로 비교하고, stale handle의 동등성과 접근 가능성, Pool 재배치, COW 분기의 공유 identity와 충돌을 네 실행 경로에서 확인한다.
  - [`value_eq_evaluation.avo`](../../../tests/llvm_values/value_eq_evaluation.avo): 모든 타입 형태에서 피연산자를 왼쪽부터 한 번씩 평가하는지, 우변이 좌변의 변수를 바꿔도 좌변의 값이 유지되는지 네 실행 경로에서 확인한다. Map, `pop`과 문자열 메서드는 네이티브 세 경로에서 확인한다.
  - 피연산자가 trap하면 뒤의 피연산자와 비교를 실행하지 않는 것을 7개 식으로 JIT·Debug·Release(LLVM 폴백 0)·WASM에서 확인한다.
  - 계약식에서 비교 함수가 필요 없는 타입(좁은 정수, `Id<T>`, `Id<T>?` 포함)을 본문과 같게 비교한다.
  - 미지원 비교(`E4001`: 함수/클로저, 도달 불가 enum variant payload, 제네릭 구체화, 상호 재귀)가 `check`·`test`·`run`·`build`·`build --release`·`build --target=wasm32-wasip2`에서 같은 AI-JSON 코드·스팬을 내며, WASM Map 비교도 AI-JSON으로 `E4017`과 타깃·스팬을 보고한다.
  - 다중 모듈 워크스페이스(`model` + `app`)의 구조적 동등 비교와 제네릭 동등 비교가 JIT 엄격 할당 감사, Debug AOT, LLVM Release(폴백 0)에서 일치한다.
  - Linux Nightly ASAN·LSan([`verify-map-asan.py`](../../../tools/verify-map-asan.py))이 7개 `value_eq_*.avo` 픽스처를 LLVM `sanitize_address`와 Cranelift canary에서 오류·누수 0건으로 검증한다.
  - [`tests/benchmarks/value_equality/measure_equality.py`](../../../tests/benchmarks/value_equality/measure_equality.py)가 24개 워크로드의 실행 시간과 최대 메모리를 교대 측정한다.
- **[`lang6_scalar_variant_eq_e2e.rs`](../../../crates/avocet-cli/tests/lang6_scalar_variant_eq_e2e.rs):**
  - 17개 payload 타입을 15개 형태(단독, Optional, Result, Enum, List, Record field와 그 중첩)에 넣은 비교 행렬을 JIT(Strict Allocation Audit), Debug, 실제 LLVM Release와 WASM에서 실행한다. 같은 payload를 7개 Map 형태에 넣은 행렬은 네이티브 세 경로에서 실행한다.
  - Cranelift 객체의 relocation과 LLVM IR에서, 비교 함수가 다른 비교 함수, 문자열 비교, 길이 읽기, Map의 borrowed 순회·lookup과 trap 외의 함수를 호출하지 않는지 확인한다.
  - [`value_eq_payload_reads.avo`](../../../tests/llvm_values/value_eq_payload_reads.avo): 좁은 음수, 생성자가 저장한 payload, generic Record field, 같은 객체의 NaN, `requires`를 비교한다.
- **소유권 계측:**
  - [`ui_jit_tests.rs`](../../../crates/avocet-codegen-cranelift/tests/ui_jit_tests.rs): 비교 1회와 1,000회의 할당·해제·COW 횟수가 같다. 여러 재귀 field의 비교는 값의 크기와 무관하게 객체 하나를 할당하고 COW 복사가 없다. 비교한 원소마다 객체 하나를 할당하는 `[Tree]`로, 길이가 다르면 원소를 비교하지 않고 첫 불일치에서 끝나는 것을 센다. Map도 크기가 다르거나 공통 key가 없으면 value를 비교하지 않고, 첫 value 불일치에서 끝난다.
  - [`map_ownership_e2e.rs`](../../../crates/avocet-cli/tests/map_ownership_e2e.rs)(`--features map-counters`): Map 비교 횟수를 늘리면 `borrowed_lookups`만 늘고 clone, drop, RC 해제, COW와 할당 횟수는 그대로다.
  - [`rt_map_storage_tests.rs`](../../../runtime/avocet-rt/tests/rt_map_storage_tests.rs): 10,000개 항목의 순회와 lookup이 모든 저장 정책에서 전역 할당·해제 0회, 사용 메모리 증가 0바이트다.
  - [`wasm_wit_tests.rs`](../../../crates/avocet-codegen-mlir/tests/wasm_wit_tests.rs): WASM 비교 함수에 RC·할당 op가 없다.
- **구조 검사** (`value_eq_mir_tests.rs`):
  - CFG에 plan table이 없다.
  - 구조 비교는 비교 함수 호출 하나다.
  - 변수의 비교는 `dup`과 복사 없이 두 변수를 빌린다. 뒤의 피연산자가 바꾸는 변수만 먼저 읽는다.
  - 재귀 Record 비교 함수는 자신을 호출하지 않는다.
  - 단일 재귀 field 함수는 `dup`/`drop`이 0이고 List local이 없다.
  - 여러 재귀 field 함수는 `[ffi.Ptr<T>]` local이 하나이고, `dup`이 0이며 `drop` 대상은 그 stack뿐이다.
- **plan 검증** (`value_eq_plan_tests.rs`): 직접 재귀 Record(단일·다중 field)는 허용하고, 상호 재귀는 거부한다.
- **증분 캐시** ([`incremental_value_eq_tests.rs`](../../../crates/avocet-codegen-cranelift/tests/incremental_value_eq_tests.rs)):
  - 무관한 편집은 비교 함수 객체를 재사용한다.
  - field 타입 변경은 비교 함수를 다시 컴파일한다.
  - 같은 소스는 새 프로젝트에서도 같은 객체를 만든다.

## Implementation Status

생성기, CFG 호출, contract 경로, Map primitive, 재귀 Record와 plan table·JSON·backend emitter 제거를 구현했고, `0.1.7-w6`에서 RFC-0019 Verification 전 항목, 백엔드 통합·진단·워크스페이스 일치, 소유권 계측·Nightly ASAN·LSan 및 `0.1.6` 대비 성능·최대 메모리 기준선 검증을 완료했다([0.1.7-w6 검증 보고서](../../reports/release-validation/0.1.7-w6-structural-equality.md)). 아래 항목은 알려진 구현 한계로 유지한다.

## Known Limitations

- **여러 재귀 field의 work stack.** 비교 한 번마다 List 객체 하나를 할당하고, 미룬 쌍의 수에 따라 원소 버퍼가 커진다. 미룰 쌍이 없는 값도 List 객체는 할당한다. RFC-0019가 요구하는 명시적 work stack의 비용이며, native stack의 고정 크기 구간으로 이를 피하려면 구간이 넘칠 때의 두 번째 경로가 필요해 채택하지 않았다.
- **WASM:** Map equality는 `E4017`이다.
- **runtime `avocet_list_eq`:** 코드 생성이 쓰지 않는 runtime 함수와 그 단위 테스트가 남아 있다. 제거 여부는 승인 대상이다.

## Related Documents

[RFC-0019](../../rfcs/0019-structural-value-comparison.md) · [ADR-0021](../../adr/0021-structural-value-equality.md) · [ADR-0024](../../adr/0024-structural-equality-functions.md) · [ValueEqPlan 설계](../mir/value-equality-plan.md) · [최적화 파이프라인](../mir/optimization-pipeline.md) · [Perceus](../memory/perceus.md) · [Value Layout](../memory/value-layout.md) · [LLVM 혼합 Release](../codegen/llvm.md) · [영속 객체 캐시](../codegen/object-cache.md) · [단형화](generics-and-type-inference.md)
