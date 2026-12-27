---
title: 값 표현
id: DESIGN-CG-001
type: design
status: active
implementation: verified
since: v0.1.0
last-reviewed: 2026-12-24
related: [DESIGN-MEM-006, DESIGN-CG-002, ADR-0006]
---

# 값 표현

## Overview

컴파일러 IR에서 값 하나가 어떤 형태인지 정한다. [메모리 배치](../memory/value-layout.md)와 독립이다. 예를 들어 레코드는 메모리에 여러 필드가 있지만 실행 중에는 포인터 하나다.

## Data Structures

`ValueLayouts::value_representation`이 타입마다 하나를 고른다.

| 표현 | 타입 |
| --- | --- |
| `Unit` | `()` |
| `Word` | 숫자, `bool`, 문자열, 리스트, 맵, 함수 값, 옵션, `Result`, enum, 표준 라이브러리 핸들 |
| `TwoWords` | `Id<T>`, `Id<T>?` |
| `Indirect` | 레코드, 튜플 |

`Word`의 문자열과 컬렉션, 옵션은 힙 객체의 포인터다. `Indirect`는 공통 배치를 가진 본문의 포인터이며, 본문은 힙이나 스택에 있을 수 있다.

## Invariants

- 표현은 타입만으로 정해지고 백엔드에 따라 달라지지 않는다.
- 두 워드 값은 정수가 아니다. 산술과 크기 비교를 하지 않고 워드별로 같은지만 비교한다.
- 포인터 여부는 [참조 카운팅 대상](../memory/perceus.md#data-structures)과 별개다. `ffi.Ptr<T>`는 포인터지만 참조 카운팅하지 않는다.
- 표현은 저장 가능성을 정하지 않는다. `ffi.View<T>`, `ffi.PinGuard<T>`, `TaskHandle<T>`, `TaskScope`는 `Word`이지만 다른 값 안에 저장할 수 없다. 이는 백엔드 제약이 아니라 언어 규칙이다([명세 3장 규칙 8](../../spec/avocet-spec.ko.md#3-메모리-모델-및-배타적-접근-규칙-mvs--perceus), `E6010`/`E2044`).
- 메모리에서 읽은 좁은 정수는 워드로 확장한 상태로 다루고, 쓸 때 원래 폭으로 줄인다.
- CFG MIR의 `NumericConvert`는 숫자 피연산자와 목적 `Ty`를 보존한다. 결과를 사용하지 않는 범위 검사도 목적 타입으로 하강하며 원래 타입은 네이티브 정수 폭 확장 이후에도 유지한다. 변환은 스칼라를 읽고 소유권을 이전하지 않지만 트랩할 수 있으므로 원래 실행 순서와 진단 위치를 보존한다. 백엔드는 함수 이름이나 결과의 사용 문맥으로 목적 타입을 추론하지 않는다. [`cfg.rs`](../../../crates/avocet-mir/src/cfg.rs) · [정수 산술 계약](../../adr/0007-checked-integer-arithmetic.md)
- 정수 산술의 범위 검사와 부호는 [승인된 산술 계약](../../adr/0007-checked-integer-arithmetic.md)에 따른다. 산술 결과의 검사는 좁히기·저장 전에 이루어진다. 64비트에서는 백엔드가 수학적 범위 초과를 검출한다. [COR-6 검증 보고서](../../reports/release-validation/0.1.2-w4-checked-integer-arithmetic.md)

COR-6 하강 방식: Cranelift는 정수 연산의 결과와 오버플로 플래그를 함께 계산한다. Cranelift 0.116의 RISC-V 하강에서 플래그 연산을 지원하지 않으므로 덧셈·뺄셈의 부호나 자리올림과 곱셈의 상위 워드로 범위 초과를 검출한다. LLVM 실행 경로는 `llvm.*.with.overflow`를 사용한다. MLIR 실행 하강에서는 정수 연산과 부호를 명시하는 검사 연산을 유지하여 WASM에서 동등한 검사로 내린다. 부호 없는 64비트의 비교·나눗셈·나머지는 부호 없는 연산으로 처리한다. 나눗셈은 제수 0 검사 뒤 부호 있는 최솟값과 `-1`의 몫만 오버플로 처리한다. 검사를 제공하지 않는 최적화 경로는 실행 검사 경로를 사용해야 한다.

[`const` 평가기](../../../crates/avocet-hir/src/const_eval.rs)는 정수 계산의 중간 결과를 `i128`로 표현하고 결과 타입의 범위를 확인한다. HIR 검사와 Cranelift의 상수 방출이 이 평가기를 공유한다. HIR은 산술 실패를 해당 식의 소스 위치와 함께 진단하므로 백엔드를 고르기 전에 CLI 명령에 전달된다.

## Backend-specific Considerations

| 백엔드 | `Word` | `TwoWords` |
| --- | --- | --- |
| Cranelift | `i64`, 부동소수점은 `f32`와 `f64` | `i128` |
| LLVM | 타입에 맞는 정수, 부동소수점, `ptr` | SSA에서는 `i128` |
| WASM | `i32`, `i64`, `f32`, `f64` | `i64` 두 개 |

## Testing and Verification

`avocet-hir`의 배치 단위 테스트와 [`llvm_pools_and_maps_e2e.rs`](../../../crates/avocet-cli/tests/llvm_pools_and_maps_e2e.rs)의 `id_handles_cross_the_cranelift_boundary_with_llvm`이 배치를 검사한다. [COR-6 종단 간 테스트](../../../crates/avocet-cli/tests/numerics_integer_boundary_matrix_e2e.rs)는 정수 실행 경계와 상수 진단을 검사한다. [숫자 변환 MIR 테스트](../../../crates/avocet-mir/tests/typed_numeric_conversion_tests.rs)는 목적 타입이 CFG에 남는지, [백엔드 테스트](../../../crates/avocet-cli/tests/numerics_typed_numeric_conversion_e2e.rs)는 숫자 타입과 저장 위치별 결과 및 정수 트랩을 검사한다.

## Implementation Status

[`value_layout.rs`](../../../crates/avocet-hir/src/value_layout.rs)에 정의되어 있고 세 백엔드가 구현한다.

## Known Limitations

두 워드보다 큰 값의 표현은 없다. 태그 상자의 payload 하나는 최대 16바이트다.

## Related Documents

[Value Layout](../memory/value-layout.md) · [ABI 하강](abi-lowering.md)
