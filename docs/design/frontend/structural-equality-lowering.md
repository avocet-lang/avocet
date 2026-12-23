---
title: 구조적 동등 비교의 MIR 비교 함수 생성
id: DESIGN-FE-003
type: design
status: draft
implementation: not-started
since: v0.1.4
last-reviewed: 2026-12-23
related: [RFC-0019, ADR-0021, DESIGN-MIR-004, DESIGN-MIR-001, DESIGN-MEM-002, DESIGN-MEM-006, DESIGN-CG-004, DESIGN-CG-007, DESIGN-FE-001]
---

# 구조적 동등 비교의 MIR 비교 함수 생성

## Overview

[RFC-0019](../../rfcs/0019-structural-value-comparison.md)의 `==`와 `!=`를 구현하는 방법을 정한다. 비교 의미와 `ValueEqPlan`의 형태는 [ValueEqPlan 설계](../mir/value-equality-plan.md)(DESIGN-MIR-004)를 따르며, 이 문서는 그 계약을 반복하지 않는다.

이 설계는 concrete plan을 MIR 단계에서 **비교 함수(equality glue)** 로 바꾼다. 비교 함수는 concrete 타입마다 하나씩 생성하는 일반 CFG 함수다. 구조 비교 위치는 그 함수의 호출이 된다. 이렇게 하면 Cranelift, LLVM, WASM은 비교 알고리즘을 따로 갖지 않고, 이미 지원하는 필드·원소·variant 접근, 분기, 반복과 호출을 코드 생성한다.

```text
HIR ValueEqRequirement ─단형화→ concrete ValueEqPlan (DESIGN-MIR-004)
        │
        ▼  avocet-mir: value_eq_glue
CFG:  t = call eq$Point(borrow a, borrow b)        // 구조 비교
      t = Binary(Eq, x, y)                          // scalar 비교
CFG:  fn eq$Point(a: Point, b: Point) -> bool { field 순서 비교, 첫 불일치에서 false }
        │
        ▼  일반 CFG 코드 생성(비교 전용 코드 없음)
Cranelift JIT/AOT · LLVM Release · WASM
```

### 현행 구현 진단 (2026-12-23, `equality` 브랜치)

이 설계는 아래 진단에서 출발한다. 근거는 커밋 `31fe911` 위의 작업 트리다.

**Plan은 재귀 구조지만 소비 코드는 재귀 합성이 아니다.** [`ValueEqKind`](../../../crates/avocet-hir/src/value_eq.rs)는 child `ValueEqPlanId`를 갖는 graph다. 그러나 각 backend의 소비 함수는 child kind 중 일부만 match하고 나머지는 `unsupported`로 거부한다.

- Cranelift `emit_scalar_aggregate_eq`는 Record/Tuple child가 Record/Tuple/Scalar일 때만 처리한다.
- `emit_enum_plan_eq`는 Optional/Result payload를 plan이 아니라 타입 기반 `emit_boxed_eq`로 넘긴다.
- `emit_list_aggregate_eq`는 Record·Tuple·Enum·List 원소만 처리한다.

새 중첩 조합은 그래서 소비 함수마다 새 match arm을 요구한다.

**같은 알고리즘이 세 번 구현되고, 지원 판정이 다섯 곳에 있다.** 아래 크기는 소비 코드의 대략적인 줄 수다.

| 위치 | 구조 비교 코드 | 약 |
| --- | --- | --- |
| Cranelift [`jit.rs`](../../../crates/avocet-codegen-cranelift/src/jit.rs) | `emit_boxed_eq`, `emit_tagged_eq`, `emit_scalar_aggregate_eq`, `emit_list_aggregate_eq`, `emit_enum_plan_eq`, `emit_scalar_map_eq`, `list_eq_kind`, `Binary` 위치의 plan 형태별 분기, `jit_ownership`·`jit_contracts`의 지원 판정 | 980줄 |
| MLIR [`lower.rs`](../../../crates/avocet-codegen-mlir/src/lower.rs) | plan을 JSON 문자열 속성으로 직렬화하는 `avocet.value_eq_{list,aggregate,list_composite,map,variant}` 5개 op | 270줄 |
| LLVM [`llvm_lower.rs`](../../../crates/avocet-codegen-mlir/src/llvm_lower.rs) | JSON 역직렬화와 `emit_aggregate_eq_node`, `emit_composite_list_eq`, `emit_scalar_map_eq`, `emit_variant_payload_eq`, `emit_variant_eq_node` | 970줄 |
| LLVM 선택 [`native_release.rs`](../../../crates/avocet-codegen-mlir/src/native_release.rs) | `variant_eq_*_supported`, 5개 op의 JSON 재해석 | 200줄 |
| WASM [`wasm_emit.rs`](../../../crates/avocet-codegen-mlir/src/wasm_emit.rs) | `emit_aggregate_eq_node`, 타입 기반 `emit_value_eq`, `emit_payload_eq` | 250줄 |
| Runtime [`core.rs`](../../../runtime/avocet-rt/src/core.rs) | `avocet_list_eq`의 정수 `kind` 해독(leaf 종류, Optional/Result 조합, nested depth) | 150줄 |
| HIR [`value_eq.rs`](../../../crates/avocet-hir/src/value_eq.rs) | `validate_current_lowering` 허용 목록, `sequence_eq_kind` 인코더 | 355줄 |

Map value 종류를 판정하는 8개 boolean(`variant_scalar`, `variant_aggregate`, `list_value`, `composite_list_value`, `aggregate_value`, `enum_value`, `identity_value`, `nested_map_value`)은 HIR validator, Cranelift, LLVM에 거의 그대로 세 번 복제되어 있다. List `kind` 인코더도 plan 기반 `sequence_eq_kind`와 타입 기반 `list_eq_kind` 두 벌이다.

LANG-6 커밋 13개(`62e7c9b`…`3394dda`)는 조합 하나를 추가할 때마다 이 중 5~8개 파일을 함께 고쳤다. 커밋 하나의 크기는 8줄에서 1,403줄이다.

**두 비교 경로가 공존해 backend 결과가 다르다.** plan이 없는 위치에서는 타입 기반 경로를 쓴다. 이런 위치는 contract, plan 형태 분기에서 빠진 경우와 Optional/Result payload다. 타입 기반 경로의 `emit_boxed_eq`는 Record·Tuple·Enum을 8-byte word, 즉 주소로 비교한다. 작업 트리에서 다음을 재현했다.

| 식 | 기대 | Cranelift JIT·Debug AOT | 실제 LLVM Release | WASM |
| --- | --- | --- | --- | --- |
| `Some(mk(1)) == Some(mk(1))` (`Flat?`) | `true` | `false` | `true` | 진단 |
| `Ok(mk(1)) == Ok(mk(1))` (`Result<Flat, str>`) | `true` | `false` | `true` | 진단 |
| `Holder.Maybe(Some(mk(1)))` 두 값 | `true` | `false` | `true` | 진단 |
| `requires a == b` (`Flat?`) | 통과 | contract trap | — | — |

검증 단계는 이 조합을 허용하므로 진단 없이 잘못된 값이 나온다. 반대로 `[S?]`, `S??`, `(i64, [i64])`와 List field를 가진 Record는 RFC상 비교 가능하다. 그런데 현재는 "type does not support value equality"라는 `E4001`로 거부된다. 언어 의미가 아니라 backend 미구현을 언어 규칙처럼 보고하는 셈이다.

**같은 접근은 이미 모든 backend에서 동작한다.** `xs[i].id`(`[Flat]`), `match` Optional의 payload field, 사용자 Enum의 Record payload와 `[[i64]]` index를 쓰는 함수는 실제 LLVM Release에서 6/6 함수가 LLVM으로 선택된다. WASM에서도 실행 결과가 같다. MLIR에는 `avocet.variant_tag`와 `avocet.variant_field` op도 이미 있다. 즉 비교 코드가 필요로 하는 저장 레이아웃 접근은 backend마다 한 번씩 이미 구현되어 있다. 비교 전용 emitter가 그 접근을 다시 구현하는 것이 중복이다.

**plan 전달.** tree MIR의 `MirExprKind::Binary { value_eq_plan }`은 node에 붙어 있어 안전하다. CFG는 이를 `MirCfgBody.value_eq_plans: HashMap<ByteSpan, ValueEqPlan>`로 평탄화하고, backend는 명령의 span으로 찾는다.

`ByteSpan`은 `{start, end}`뿐이며 파일과 인스턴스를 구분하지 않는다. 현재 안전한 이유는 몇 가지 우연한 불변 조건이다.

- tree 인라인이 단형화 이전에 같은 모듈의 비generic 함수만 대상으로 한다.
- 단형화 뒤에 CFG를 다시 만든다(`monomorphize_with_cfgs` → `rebuild_cfgs`).
- 한 파일 안에서 서로 다른 비교식은 span이 다르다.

이 조건은 검사되지 않고, 충돌하면 `HashMap::insert`가 조용히 덮어쓴다. 일부 소비자는 span으로 찾지도 않는다. `jit_ownership`은 `value_eq_plans.values().any(|p| ty == lhs)`로 타입을 검색하고, `jit_contracts`는 타입에서 plan을 다시 만든다.

### 지연의 근본 원인

1. **소비 위치가 너무 낮다.** plan을 backend 코드 생성기가 직접 해석하므로 비교 알고리즘이 CLIF, 텍스트 LLVM IR, WASM 바이트로 세 번 쓰인다. 각 경로는 가능한 child 조합을 별도로 열거한다.
2. **재귀가 plan graph가 아니라 고정된 kind 쌍 위에서 일어난다.** 그래서 지원 범위는 열거한 조합의 합집합이고, 새 nesting 깊이마다 작업이 늘어 수렴하지 않는다.
3. **지원 판정을 여러 곳에서 맞춰야 한다.** `validate_current_lowering`, Release 선택, Cranelift ownership 판정이 각 backend 구현과 일치해야 한다.
4. **runtime helper의 정수 `kind`는 composite를 표현하지 못한다.** 그래서 composite용 별도 경로가 생긴다.
5. **site마다 inline 전개한다.** 함수 경계가 없으므로 재귀 타입을 표현할 수 없고, 비교 위치마다 같은 코드가 반복된다.

## Goals and Non-goals

**목표**

- plan graph를 한 곳(MIR)에서 재귀 합성해, 새 중첩 조합에 코드를 추가하지 않고도 RFC-0019의 모든 비교 가능 타입을 지원한다.
- backend는 비교 전용 로직 없이 일반 MIR 코드 생성만 사용한다. 저장 레이아웃이나 runtime ABI 때문에 필요한 primitive는 예외다.
- span-keyed plan table을 제거하고, 비교 명령이 비교 방법을 직접 가리키게 한다.
- runtime reflection이나 동적 plan 해석 없이 concrete 타입별 정적 코드를 만든다.
- 기존 테스트와 RFC-0019 의미·완료 조건을 유지한다.

**범위 밖**

- 비교 의미, plan 형태, 비교 가능성 규칙의 변경. 이는 DESIGN-MIR-004와 RFC-0019를 따른다.
- 복합 타입 순서 비교, 사용자 정의 비교와 Map key 타입 확장.
- runtime 재귀 값 비교의 명시적 work stack 구현. 재귀 타입 지원 여부는 [Known Limitations](#known-limitations)의 결정 사항이다.

## Requirements

- [RFC-0019](../../rfcs/0019-structural-value-comparison.md): 좌→우 한 번 평가, 선언·index 순서, 활성 payload만 관찰, IEEE scalar, 첫 불일치 종료, 무복제·무RC 변경·무COW 분리, Map borrowed lookup, `x == x` 상수 접기 금지.
- [ADR-0021](../../adr/0021-structural-value-equality.md): 모든 backend가 같은 concrete plan을 따른다.
- [Perceus](../memory/perceus.md): borrowed 매개변수와 borrowed local에는 `dup`/`drop`을 넣지 않는다.
- [영속 객체 캐시](../codegen/object-cache.md): 생성 함수는 결정적인 이름과 본문을 가져 함수 단위 재사용이 가능해야 한다.

## Design Principles

- **재귀는 plan graph에서 한 번만 한다.** 비교 함수 생성기는 plan node kind마다 규칙을 하나씩 가진다. child는 그 child의 비교 함수를 호출하거나 scalar 비교를 직접 쓰는 방식으로 소비한다. node kind 쌍을 열거하지 않는다.
- **레이아웃은 기존 MIR 접근이 책임진다.** Field·Index place, `VariantTag`와 `VariantField`, List 길이가 backend별 레이아웃을 이미 숨긴다. 비교 함수는 offset, stride, niche를 알지 못한다.
- **backend 특수 처리는 ABI가 요구할 때만 둔다.** Map 순회·lookup과 scalar leaf 비교만 backend primitive다.
- **최적화 특수화는 정확성 경로 뒤에 둔다.** 의미가 byte 비교와 같다고 증명된 경우(정수·bool·unit leaf List)에만 runtime 고속 경로를 쓴다.

## Invariants

1. CFG의 `==`/`!=`는 두 형태뿐이다. 피연산자가 scalar 비교 타입이면 `Binary(Eq|Ne)`, 그 밖에는 비교 함수 호출이다. `Ne`는 같은 호출 결과의 부정이다. backend가 비교 방법을 결정하려고 plan, span 또는 타입 검색을 하지 않는다.
2. 비교 함수 `eq$<mangle(T)>`는 concrete 타입 `T`의 plan root 하나에 대응한다. 같은 모듈의 같은 `T`는 하나의 함수를 공유한다. 이름과 본문은 `T`와 그 선언만으로 결정된다.
3. 비교 함수의 두 매개변수는 `Borrowed`다. 본문의 field·element·payload 읽기는 borrowed local 또는 place operand로만 쓴다. 그래서 Perceus는 `dup`/`drop`, allocation이나 COW 분리를 넣지 않는다.
4. 본문은 plan의 비교 순서를 그대로 따른다. Record/Tuple은 선언 순서, List는 길이 뒤 index 순서, Variant는 tag 뒤 활성 payload만 비교하며, 첫 불일치에서 `false`를 반환한다. 비활성 payload, padding과 주소는 읽지 않는다.
5. 피연산자 평가는 호출 전 caller에서 끝난다. 비교 함수는 trap을 내지 않으며 입력을 바꾸지 않는다.
6. 비교 함수를 만들 수 없는 타입은 HIR/단형화 단계의 `E4001`이다. 이 진단은 RFC상 비교 불가능한 타입에만 쓴다. target이 primitive를 지원하지 않는 경우는 target을 밝힌 `E4017`이며, 언어 규칙처럼 보고하지 않는다.
7. 정적 타입 깊이는 비교 함수 호출 깊이와 같다. 재귀 타입의 비교 함수는 자신을 호출하지 않는다. 재귀 타입을 지원하기 전까지 재귀 plan은 진단으로 거부한다.

## Data Structures

- **`MirProgram.functions`의 생성 함수.** 비교 함수는 단형화 인스턴스처럼 일반 `MirFunction`과 `MirCfgBody`로 추가한다. 다음 표지를 둔다.
  - `is_pub = false`: AOT에서 `Linkage::Local`이므로 모듈 간 이름 충돌이 없다.
  - `inline` hint: LLVM이 작은 비교 함수를 호출 위치에 펼친다.
  - 매개변수 `Borrowed`
- **`ValueEqGlueRegistry`** (`avocet-mir`, 신규, 모듈 범위): `Ty → 함수 이름` 표와 생성 대기열.
- **`MirRvalue::MapEq { left, right, value: MapValueEq }`** (신규, Map만): `MapValueEq`는 `Scalar(Ty)` 또는 `Glue(String)`이다. Map 순회와 borrowed lookup은 runtime ABI(iterator state, descriptor slot)이므로 backend primitive로 남긴다. 각 entry의 value 비교만 비교 함수 호출로 위임한다.
- **제거:** `MirCfgBody.value_eq_plans`, 5개 `avocet.value_eq_*` MLIR op와 JSON 속성, `sequence_eq_kind`, `list_eq_kind`, `validate_current_lowering`의 조합 허용 목록.
- **유지:** HIR `ValueEqRequirement`, `ValueEqPlan`, tree MIR의 `Binary { value_eq_plan, value_eq_requirement }`, 증분 fingerprint 입력.

## Algorithms

### 생성 시점

`avocet-mir`의 `lib.rs` 파이프라인에서 단형화와 CFG 재생성(`monomorphize_with_cfgs`) 이후, ownership 패스 이전에 `value_eq_glue` 패스를 실행한다. 이때 모든 plan은 concrete다.

1. CFG builder는 `Binary { value_eq_plan: Some(plan) }`의 root가 scalar가 아닐 때 다음을 한다.
   - registry에 `plan.root` 타입을 요청한다.
   - `Call eq$T(left, right)`를 내고, `Ne`이면 `Unary(Not)`를 덧붙인다.
   - 피연산자는 지금처럼 좌→우로 먼저 lower한다.
2. 패스는 registry 대기열이 빌 때까지 비교 함수 본문을 만든다. child가 새 타입을 요청하면 대기열에 추가된다.
3. contract와 `old` 식의 비교도 같은 CFG 경로로 lower한다. 그러면 `jit_contracts`의 타입 기반 비교는 사라진다.

### plan node별 본문 규칙

비교 함수 본문은 entry → 비교 단계 → `return true`이며, 실패는 공통 `return false` 블록으로 간다.

| Plan node | 본문 |
| --- | --- |
| `ScalarEq` | 호출 위치와 같은 `Binary(Eq)`. IEEE float, `str_eq` 등 기존 scalar lowering을 쓴다. |
| `IdentityEq` | `Id<T>`의 두 identity word에 대한 scalar 비교 primitive. 기존 direct `Id` 비교 lowering을 재사용한다. |
| `RecordEq` / `TupleEq` | 선언 순서로 field place `a.f`, `b.f`를 읽고 child를 비교한 뒤 `SwitchBool`로 첫 불일치에서 종료한다. |
| `VariantEq` | Optional은 `none` 판정이 먼저다. 둘 다 `none`이면 true, 하나만 `none`이면 false다. 이어 `VariantTag`가 다르면 false다. 같으면 `SwitchMatch`로 각 variant에 분기하고 `VariantField` slot을 순서대로 child 비교한다. Optional/Result/Enum과 niche/boxed 표현 차이는 기존 `VariantTag`/`VariantField`/`none` lowering이 처리한다. |
| `SequenceEq` | 길이가 다르면 false. 아니면 index loop에서 `a[i]`, `b[i]`의 child를 비교한다. 정수·bool·unit leaf는 `avocet_list_eq(kind=0)` 한 번으로 대체할 수 있다(최적화). |
| `MapEq` | `MapEq { value }` primitive. value가 scalar면 `Scalar(Ty)`, 아니면 `Glue(eq$V)`다. |

child 비교 규칙은 하나다. child가 `ScalarEq`이면 `Binary(Eq)`를 직접 쓰고, 그 밖에는 child 타입의 비교 함수를 호출한다. 이 규칙만으로 `[S?]`, `S??`, `(i64, [i64])`, List field Record, `Map<_, [[Record]]>` 같은 임의 중첩이 추가 코드 없이 합성된다.

### 재귀 타입

plan builder는 이미 `in_progress`로 순환을 닫는다. 비교 함수 생성기는 registry에서 자기 자신을 찾으면 그 plan을 재귀로 표시하고 `E4001`로 거부한다(불변 조건 7). work stack 구현을 승인하면 이 규칙만 바꾼다.

## Interfaces and Contracts

- **HIR → MIR:** 변경 없다. `ValueEqRequirement`와 단형화 시 concrete plan 생성은 DESIGN-MIR-004를 따른다.
- **MIR → backend:** 구조 비교는 일반 `Call`이다. backend가 새로 지원할 것은 `MirRvalue::MapEq` 하나다. Cranelift와 LLVM의 기존 Map 순회 골격(`emit_scalar_map_eq`의 len/iter/lookup 부분)을 재사용하고, value 분기 cascade는 `Scalar` 비교 또는 `Glue` 호출 두 갈래로 줄인다. WASM은 Map equality를 지원하지 않으므로 `E4017`이다.
- **지원 판정:** `validate_current_lowering`은 다음만 판정한다.
  - RFC상 비교 불가 타입(Function/Closure)
  - Map key 타입 제약
  - 재귀 plan
  - target이 지원하지 않는 primitive(WASM Map)

  backend별 조합 허용 목록은 없다. LLVM Release 선택은 비교 함수도 일반 함수처럼 판정한다.
- **Release 혼합 실행:** 비교 함수는 일반 함수이므로 LLVM이 거절하면 그 함수만 Cranelift로 간다. RFC-0019대로 fallback은 LLVM 완료 근거가 아니며 `--verbose` 선택 로그로 확인한다.

## Error Handling and Edge Cases

- `x == none`은 지금처럼 plan 없이 tag만 읽는다.
- 문자열 순회 변수와 ASCII 한 글자 비교는 CFG builder가 바이트 비교로 바꾸므로 비교 함수를 만들지 않는다(DESIGN-MIR-004).
- 빈 Record, 빈 Tuple과 unit field는 비교 단계 없이 true다.
- 같은 주소, alias, COW 공유값도 본문을 실행한다. NaN 때문에 주소 단축은 금지된다.
- 비교 함수 생성에 실패하면 원래 비교 위치의 span으로 진단한다. 경로는 `field xs -> list element`처럼 plan 경로로 표시한다.

## Backend-specific Considerations

| 항목 | 이유 | 위치 |
| --- | --- | --- |
| scalar leaf 비교 | IEEE `fcmp`, 정수 폭, `str_eq` runtime 호출은 target별 명령이다. 이미 `Binary`에 구현되어 있다. | 기존 |
| Field/Index/Variant 접근 | Record offset, List data·stride, LLVM stack-promoted List의 8-byte 원소, WASM 32-bit 포인터, Optional niche와 boxed 표현 | 기존 일반 lowering |
| `MapEq` 순회·lookup | runtime iterator state, descriptor slot, borrowed lookup ABI | backend primitive(신규 MIR op, 기존 골격 재사용) |
| 정수 leaf List 고속 경로 | byte 비교와 의미가 같다고 증명된 경우만 | runtime `avocet_list_eq(kind=0)` |

그 밖의 비교 전용 코드는 둘 이유가 없다. Record/Tuple/Enum/Optional/Result/List 조합별 emitter와 plan JSON 전달이 여기에 든다.

## Performance Considerations

- **코드 크기·컴파일 시간:** 같은 타입의 비교가 모듈당 한 함수로 모인다. 현재는 비교 위치마다 전개하므로 `Map<_, Enum>` 하나에 수백 줄의 CLIF가 위치마다 생긴다. Record 선언을 바꾸면 영속 캐시에서는 비교 함수와 실제로 CLIF가 바뀐 함수만 다시 컴파일한다.
- **실행 시간:**
  - LLVM Release: 비교 함수는 local linkage와 `inline` hint로 펼쳐질 수 있다.
  - Cranelift: 원소·field마다 호출이 생긴다. Debug/JIT 경로라 정확성을 우선한다.
  - 회귀가 측정되면 그때 Cranelift에서 scalar-only Record 비교 함수를 호출 위치에 펼치는 특수화를 검토한다.
- **측정 대상:** RFC-0019 완료 조건의 workload(입력 크기, 중첩 깊이, 불일치 위치, COW 공유, 원소 타입)를 기존 구현 대비 측정한다.

## Testing and Verification

- **기존 회귀를 그대로 유지한다:** [`lang6_llvm_eq_e2e.rs`](../../../crates/avocet-cli/tests/lang6_llvm_eq_e2e.rs), [`value_eq_plan_tests.rs`](../../../crates/avocet-hir/tests/value_eq_plan_tests.rs), [`value_eq_mir_tests.rs`](../../../crates/avocet-mir/tests/value_eq_mir_tests.rs), [`wasm_wit_tests.rs`](../../../crates/avocet-codegen-mlir/tests/wasm_wit_tests.rs). 기대값은 언어 수준이라 아키텍처와 무관하다.
- **추가할 회귀:**
  - 이 문서의 재현 사례(Optional/Result/Enum 안의 Record, contract)
  - 현재 `E4001`인 `[S?]`, `S??`, `(i64, [i64])`, List field Record의 JIT·Debug·실제 LLVM Release·WASM parity
- **구조 검사:**
  - CFG에 `value_eq_plans`가 없다.
  - 구조 비교는 `Call eq$T` 하나다.
  - 같은 타입의 비교 함수는 모듈당 하나다.
  - 비교 함수 본문의 RC 통계는 `dup_count == drop_count == 0`이다.
- **RFC-0019 완료 조건:** Strict Allocation Audit, allocation/clone/RC/COW 계측, Pool/Id·COW 행렬, 성능 기준선. 아키텍처와 별개로 남은 작업이다.

## Implementation Status

미구현(draft)이다. 현행 구현은 [현행 구현 진단](#현행-구현-진단-2026-12-23-equality-브랜치)에 정리했다. 승인 후 다음 순서로 진행한다. 각 단계는 기존 회귀를 통과한 상태로 끝낸다.

1. **Spike(검증):** Record/Tuple/Optional·Record 비교 함수를 만들고 세 backend에서 실행한다. RC 0, LLVM 선택과 성능을 확인해 이 설계의 전제를 검증한다.
2. **생성기:** `ScalarEq`·`IdentityEq`·`RecordEq`·`TupleEq`·`VariantEq`·`SequenceEq` 규칙, registry, CFG 호출 생성, contract 경로를 만든다. 이어 `value_eq_plans`와 Cranelift·LLVM·WASM의 구조 비교 emitter 및 MLIR op를 삭제한다.
3. **Map:** `MirRvalue::MapEq` primitive를 Cranelift·LLVM에 만들고 WASM에는 진단을 둔다. backend별 value 분기 cascade를 삭제한다.
4. **정리:** `validate_current_lowering`을 축소한다. runtime `avocet_list_eq`는 정수 leaf 고속 경로만 남긴다. DESIGN-MIR-004, 명세 지원표와 일정을 갱신하고, 승인 결과는 ADR로 기록한다.

**재사용:** HIR plan·requirement·단형화·증분 fingerprint는 그대로 쓴다. Map 순회 골격(Cranelift·LLVM), scalar leaf lowering, runtime borrowed iterator/lookup, 기존 회귀도 재사용한다. **삭제 예상:** 현행 구현 진단 표 중 Map 골격과 scalar 경로를 뺀 약 2,500줄. **추가 예상:** `value_eq_glue` 패스와 `MapEq` primitive 약 600~900줄.

## Known Limitations

- **재귀 타입:** RFC-0019는 지원 시 native stack이 값 깊이에 비례하지 않을 것을 요구한다. 비교 함수 호출은 그 조건을 만족하지 않으므로 재귀 plan은 계속 진단으로 거부한다. 지원하려면 명시적 work stack을 쓰는 설계를 따로 정해야 한다. 그 stack이 allocation을 하는 경우 RFC의 무할당 계약과의 관계도 정해야 한다.
- **Cranelift 호출 비용:** 비교 함수를 Cranelift에서 inline하지 않으므로 작은 Record의 대량 비교는 현재 전개 방식보다 느릴 수 있다. Spike에서 측정한다.
- **전제 확인 필요:** 비교 함수 본문의 projected place operand가 Perceus에서 `dup` 없이 처리되는지는 Spike에서 RC 통계로 확인한다. 처리되지 않으면 RFC-0011의 borrowed local 방식을 쓴다.

## Related Documents

[RFC-0019](../../rfcs/0019-structural-value-comparison.md) · [ADR-0021](../../adr/0021-structural-value-equality.md) · [ValueEqPlan 설계](../mir/value-equality-plan.md) · [최적화 파이프라인](../mir/optimization-pipeline.md) · [Perceus](../memory/perceus.md) · [Value Layout](../memory/value-layout.md) · [LLVM 혼합 Release](../codegen/llvm.md) · [영속 객체 캐시](../codegen/object-cache.md) · [단형화](generics-and-type-inference.md)
