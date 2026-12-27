# Hotfix: 동등 비교 구현과 어긋난 테스트 기대값 정리

상태: `complete` | 담당: `0.1.6-w1` | 작성일: `2026-12-23`

## 문제

### 현재 동작

`hotfix` 브랜치 `91e8d8f`의 전체 테스트는 739개 중 4개가 실패했다. `llvm` 브랜치를 병합한 뒤에는 `week97`만 남았다. `arena.avo` 테스트는 [제네릭 비교 결함](2026-12-23-generic-equality-instantiation.md)에서 다룬다. 나머지 셋은 구현과 테스트의 기대가 다르다.

| 테스트 | 기대 | 실제 |
| --- | --- | --- |
| `avocet-hir`의 `rejects_equality_on_types_without_value_equality` | E4001 11개 | 8개. 평면 레코드의 `==`·`!=`와 튜플의 `==`가 이제 허용된다. |
| `week88`의 `function_value_equality_and_printing_are_rejected` | `Equality operator '==' is not supported on type 'fn(i64) -> i64'` | `Equality operator '==' is not supported: type 'fn(i64) -> i64' does not support value equality.` |
| `week97`의 `list_mutation_matches_debug_and_preserves_cow_ownership` | `main`을 LLVM이 컴파일(`llvm-fns=1/1`) | 옵션 `==`를 LLVM으로 만들지 못해 Cranelift로 전환 |

`week97`은 `AVOCET_TEST_REQUIRE_LLVM=1`일 때만 실패한다. 이 변수가 없으면 LLVM 사용 여부를 확인하지 않고 통과한다.

### 기대 동작

테스트가 현재 계약을 검사하고, 비교할 수 없는 타입은 계속 E4001로 거부된다.

### 재현

~~~sh
cargo nextest run -p avocet-hir -E 'test(rejects_equality_on_types_without_value_equality)'
cargo nextest run -p avocet-cli -E 'test(function_value_equality_and_printing_are_rejected)'
AVOCET_TEST_REQUIRE_LLVM=1 cargo nextest run -p avocet-cli -E 'test(list_mutation_matches_debug_and_preserves_cow_ownership)'
~~~

## 영향과 원인

- 영향받는 사용자·기능·타깃: 앞의 두 테스트는 사용자 프로그램에 영향이 없다. `week97`의 프로그램은 결과가 맞지만 Release에서 LLVM 최적화를 받지 못한다. 실패가 남아 있으면 새 회귀를 구분하기 어렵다.
- 원인 판단:
  - `avocet-hir`: 평면 레코드와 튜플의 비교가 RFC-0019에 따라 지원됐는데 테스트의 개수가 그대로다.
  - `week88`: 진단 문구가 바뀌었다. 거부하는 다섯 식은 모두 여전히 오류다. 레코드 `C`와 리스트는 실패한 구성 요소를 `through C.f`, `through list element`로 알려 준다.
  - `week97`: [`native_release.rs`](../../../crates/avocet-codegen-mlir/src/native_release.rs)가 `avocet.cmp_eq`를 문자열에만 허용한다. 테스트를 추가한 뒤인 `ff2645a`에서도 같은 전환이 일어났다.
- 근거: 테스트 출력과 `avocet build --release --verbose`의 `operation 'avocet.cmp_eq(!avocet.obj, !avocet.obj)'`.
- 명세상 제한인지 구현 결함인지: 앞의 둘은 테스트가 오래된 것이다. `week97`은 이미 알려진 구현 한계로, [백로그](../../roadmap/backlog.md#컴파일러와-백엔드)의 "옵션 `==`의 LLVM 하강"과 같다.

## 범위

### 포함

- 두 진단 테스트를 현재 계약에 맞춘다.
- `week97`의 처리 방법을 정한다.

### 제외

- 진단 개수나 LLVM 확인을 없애 테스트를 통과시키는 변경.
- `Err("err") == Ok(a)` 진단의 `<error>` 수정. [별도 계획](2026-12-23-equality-operand-typing.md)에서 다룬다.

## 관련 계약과 설계

- 명세: [영문 명세](../../spec/avocet-spec.md)의 함수 값(동등 비교와 출력 불가)과 구조적 동등 비교.
- 설계 또는 ADR: [RFC-0019](../../rfcs/0019-structural-value-comparison.md), [ValueEqPlan 설계](../../design/mir/value-equality-plan.md), [LLVM 백엔드](../../design/codegen/llvm.md).
- 기존 회귀 테스트·사례: 위 표의 세 테스트.

## 수정 계획

1. [x] `avocet-hir`: 허용된 비교를 거부 목록에서 뺐다(`3e0c439`).
2. [x] `week88`: 새 문구와 실패 경로를 검사한다(`3e0c439`).
3. [x] `week97`: 옵션 `==`의 LLVM 하강을 구현한다. RFC-0019가 실제 LLVM 실행을 요구하므로 우선 이 방법을 검토한다. 범위가 크면 마일스톤으로 옮기고, 그동안 테스트가 전환을 명시적으로 기대하게 한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 진단 테스트 둘 | 위 재현 명령 | 통과 | 통과 |
| `week97` | 위 재현 명령 | LLVM 필수 설정에서 통과 | 통과: `avocet.none_eq`로 LLVM이 컴파일한다(`29ed681`) |
| 음성 대조 | `avocet-hir/src/value_eq.rs`에서 `Ty::Fn` 비교를 임시 허용 후 두 진단 테스트 실행 | 테스트가 실패한다 | 통과: `rejects_equality_on_types_without_value_equality` (`0/9` 실패)와 `function_value_equality_and_printing_are_rejected` (함수 비교 진단 누락으로 실패) 모두 실패 확인 후 원복 |
| 전체 회귀 | `AVOCET_TEST_REQUIRE_LLVM=1 cargo nextest run --workspace` | 새 실패 없음 | `cargo test --workspace`(LLVM·wasmtime 필수) 760개 통과 및 `0.1.6-w1` 회귀 통과 |

## 위험과 복구

- 회귀 가능성이 있는 영역: 옵션 `==`를 LLVM으로 내리면 payload의 비교와 임시값 해제가 백엔드마다 달라질 수 있다.
- 실패 시 복구 또는 변경 되돌리기: 테스트 정리와 LLVM 하강을 따로 커밋한다.

## 결과

진단 테스트 둘은 `llvm` 브랜치의 `3e0c439`로 정리됐다. `week97`은 `equality` 브랜치의 `29ed681`에서 `avocet.none_eq`로 옵션 `==`를 LLVM으로 내려 통과한다. `0.1.6-w1`에서 `Ty::Fn` 임시 허용 음성 대조로 두 진단 테스트가 실제 거부 회귀를 잡음을 확인하고 완료 처리했다.
