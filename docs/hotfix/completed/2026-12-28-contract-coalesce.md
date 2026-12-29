# Hotfix: 계약식의 `??`와 값 생성식이 빌드에서 실패함

상태: `completed` | 담당: `Claude` | 작성일: `2026-12-28` | 완료일: `2026-12-29`

심각도: `S4` | 진단 항목: `CON-4` | 대상: Avocet 0.1.7, Windows x86-64

## 문제

### 현재 동작

`requires (limit ?? 0) >= 0`이 `check`를 통과한 뒤 `unsupported integer binary op Coalesce in contract`로 끝난다. `if` 식, `Some(...)`, 튜플, enum 값, 문자열 보간도 비슷하게 실패한다.

### 기대 동작

함수 본문과 같은 값으로 계약을 검사한다.

### 재현

케이스: [`testset/defects/contract_coalesce.avo`](../../../testset/defects/contract_coalesce.avo)

```avocet
fn page_size(limit: i64?) -> i64
    requires (limit ?? 1) > 0
{
    return limit ?? 20
}

test "a precondition can use a fallback" {
    assert page_size(none) == 20
    assert page_size(Some(5)) == 5
}

test "a failed fallback precondition traps" {
    assert page_size(Some(-3)) == -3
}
```

```text
avocet test --offline testset/defects/contract_coalesce.avo
```

```text
error: Cranelift JIT failed: unsupported integer binary op Coalesce in contract
```

케이스의 테스트 본문을 `main`으로 옮겨 네이티브로 실행한 결과다.

| 명령 | 결과 |
| --- | --- |
| `avocet check` | 통과 |
| `avocet run` (Debug) | error: AOT build failed: unsupported integer binary op Coalesce in contract |
| `avocet run --release` | cannot lower 1 of 2 functions |

## 영향과 원인

- 영향받는 타깃: 위 표에서 확인한 네이티브 경로. WASM은 확인하지 않았다.
- 원인 판단(확인): `crates/avocet-codegen-cranelift/src/support/contracts.rs`는 분기가 필요한 식과 힙 값을 만드는 식을 하강하지 않는다.
- 근거: 위 재현 결과와 컴파일러 소스. 소스 경로는 Avocet 컴파일러 저장소 기준이다.
- 명세 근거: §5: 계약식의 종류를 제한하지 않는다. 컴파일러 저장소의 RFC-0030(초안)은 호출이 아닌 식을 제한하지 않는다고 적는다. 미해결 계획 `2026-12-26-contract-clause-calls.md`는 함수·메서드 호출만 다룬다.

## 범위

### 포함

- 위 증상의 수정과 회귀 케이스 통과.

### 제외

- 이 문서에 적지 않은 새 문법이나 의미론의 추가.

## 관련 계약과 설계

- 명세: [압축 명세](../../spec/avocet-spec.md)
- 기존 회귀 케이스: [`testset/defects/contract_coalesce.avo`](../../../testset/defects/contract_coalesce.avo)

## 수정 계획

1. [x] 원인이 소스와 일치하는지 다시 확인하고 다른 백엔드의 영향을 조사한다.
2. [x] 계약식을 본문과 같은 하강으로 처리한다. 계약식이 만든 값은 검사 직후 해제하고 메모리 감사로 확인한다.
3. [x] JIT, Debug, LLVM Release, WASM의 결과가 같은지 확인한다.
4. [x] 관련 문서와 이 계획의 결과를 갱신한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 재현 사례 | `language_defect_cases_e2e`의 `contract_coalesce` | JIT, Debug, LLVM Release, WASM에서 기대 결과와 일치 | 통과 |
| 관련 회귀 | `language_contract_clause_calls_e2e`, `language_contract_conditions_e2e`, `language_contract_old_values_e2e` | 모두 통과 | 16건 통과 |

## 결과

`??`, `if` 식, `Some(...)`, 튜플, 문자열 보간은 [11e](2026-12-26-contract-clause-calls.md)에서 해결됐다.

값을 담는 enum 생성(`Shape.Line(n)`)은 11e의 호출 검사가 함수 값 호출로 잘못 판단해 `E4030`으로 거부했다. 계약식이 부르는 함수의 본문에 있어도 같았다. [`contract_calls.rs`](../../../crates/avocet-hir/src/lower/contract_calls.rs)가 variant 생성자를 값 생성으로 다루고 인자만 검사하도록 고쳤다. 명세는 호출이 아닌 식을 제한하지 않으므로 바뀌지 않는다.

`language_contract_clause_calls_e2e`가 JIT, Debug, LLVM Release, WASM에서 같은 결과를 확인한다. 문자열과 리스트를 담는 variant, 제네릭 enum, 다른 모듈의 enum, 호출한 함수 안의 생성, 위반과 남은 할당을 포함한다.

[`language_defect_cases_e2e`](../../../crates/avocet-cli/tests/language_defect_cases_e2e.rs)를 추가했다. `testset/defects`의 케이스 가운데 결함을 고친 것을 네 백엔드에서 실행하고 `.json`의 기대값과 비교한다.
