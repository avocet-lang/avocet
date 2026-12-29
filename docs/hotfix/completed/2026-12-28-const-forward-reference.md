# Hotfix: 뒤에 선언한 상수를 참조하면 빌드가 실패함

상태: `completed` | 담당: `Claude` | 작성일: `2026-12-28` | 완료일: `2026-12-29`

심각도: `S4` | 진단 항목: `CST-4` | 대상: Avocet 0.1.7, Windows x86-64

## 문제

### 현재 동작

선언 순서만 바꾸면 되는 프로그램이 실패한다. `check`는 상수를 쓴 위치에 `E4017`을 내고, `test`는 `unknown constant 'BASE' in const expression`으로 끝나 상수를 쓰지 않는 테스트까지 실행되지 않는다.

### 기대 동작

선언 순서와 관계없이 같은 값을 낸다.

### 재현

케이스: [`testset/defects/const_forward_reference.avo`](../../../testset/defects/const_forward_reference.avo)

```avocet
const TIMEOUT: i64 = BASE * 3
const BASE: i64 = 5

test "a constant can use a later constant" {
    assert TIMEOUT == 15
}
```

```text
avocet test --offline testset/defects/const_forward_reference.avo
```

```text
error: Cranelift JIT failed: unknown constant 'BASE' in const expression
```

케이스의 테스트 본문을 `main`으로 옮겨 네이티브로 실행한 결과다.

| 명령 | 결과 |
| --- | --- |
| `avocet check` | E4017 |
| `avocet run` (Debug) | E4017 |

### 우회 방법

다음 코드는 같은 컴파일러에서 통과한다.

```avocet
const BASE: i64 = 5
const TIMEOUT: i64 = BASE * 3

test "workaround" {
    assert TIMEOUT == 15
}
```

## 영향과 원인

- 영향받는 타깃: 위 표에서 확인한 네이티브 경로. LLVM Release는 확인하지 않았다. WASM은 확인하지 않았다.
- 원인 판단(확인): 상수를 선언 순서대로 평가하며, `crates/avocet-hir/src/const_eval.rs`는 아직 평가하지 않은 이름을 모르는 상수로 처리한다.
- 근거: 위 재현 결과와 컴파일러 소스. 소스 경로는 Avocet 컴파일러 저장소 기준이다.
- 명세 근거: 최상위 선언의 순서를 제한하는 규칙이 없다. 함수와 타입은 뒤에 선언한 것을 참조할 수 있다.

## 범위

### 포함

- 위 증상의 수정과 회귀 케이스 통과.

### 제외

- 이 문서에 적지 않은 새 문법이나 의미론의 추가.

## 관련 계약과 설계

- 명세: [압축 명세](../../spec/avocet-spec.md)
- 기존 회귀 케이스: [`testset/defects/const_forward_reference.avo`](../../../testset/defects/const_forward_reference.avo)

## 수정 계획

1. [x] 원인이 소스와 일치하는지 다시 확인하고 다른 백엔드의 영향을 조사한다.
2. [x] 의존 순서로 평가한다. [순환 참조](../2026-12-28-const-cycle.md)와 같은 의존 그래프를 쓸 수 있다.
3. [x] JIT, Debug, LLVM Release, WASM의 결과가 같은지 확인한다.
4. [x] 관련 문서와 이 계획의 결과를 갱신한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 재현 사례 | `language_defect_cases_e2e`의 `const_forward_reference` | JIT, Debug, LLVM Release, WASM에서 기대 결과와 일치 | 통과 |
| 관련 회귀 | `avocet-hir`의 `defect_rules_tests`, `language_defect_cases_e2e`의 `edges::const_order` | 모두 통과 | 통과 |

## 결과

상수를 선언 순서대로 평가해 뒤에 선언한 이름을 모르는 상수로 처리했다. 초기화 식의 검사와 진단은 선언 순서대로 하고, 평가는 `const_order`가 정한 의존 순서로 한다. 백엔드도 이 순서로 상수를 받는다. [`const_order.avo`](../../../crates/avocet-cli/tests/defect_edges/const_order.avo)가 여러 단계의 의존과 함수, 문자열, `bool`, `u8` 상수를 네 백엔드에서 확인한다.
