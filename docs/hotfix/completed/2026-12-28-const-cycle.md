# Hotfix: 상수의 순환 참조를 진단하지 않음

상태: `completed` | 담당: `Claude` | 작성일: `2026-12-28` | 완료일: `2026-12-29`

심각도: `S3` | 진단 항목: `CST-2` | 대상: Avocet 0.1.7, Windows x86-64

## 문제

### 현재 동작

상수를 본문에서 쓰지 않으면 `check`가 통과하고, 빌드가 위치와 코드 없이 `unknown constant 'B' in const expression`으로 끝난다. 본문에서 쓰면 `check`가 순환이 아니라 상수를 쓴 위치에 `E4017`을 낸다. `const A: i64 = A + 1`도 같다.

### 기대 동작

순환을 이루는 선언을 위치와 함께 거부한다.

### 재현

케이스: [`testset/defects/const_cycle.avo`](../../../testset/defects/const_cycle.avo)

```avocet
const WIDTH: i64 = HEIGHT * 2
const HEIGHT: i64 = WIDTH / 2

test "cyclic constants have no value" {
    assert WIDTH == HEIGHT * 2
}
```

```text
avocet test --offline testset/defects/const_cycle.avo
```

```text
error: Cranelift JIT failed: unknown constant 'HEIGHT' in const expression
```

케이스의 테스트 본문을 `main`으로 옮겨 네이티브로 실행한 결과다.

| 명령 | 결과 |
| --- | --- |
| `avocet check` | E4017 |
| `avocet run` (Debug) | E4017 |

## 영향과 원인

- 영향받는 타깃: 위 표에서 확인한 네이티브 경로. LLVM Release는 확인하지 않았다. WASM은 확인하지 않았다.
- 원인 판단(확인): `crates/avocet-hir/src/const_eval.rs`는 이름을 찾지 못하면 문자열 오류를 돌려주고, 백엔드가 이 오류를 그대로 출력한다. `check`는 상수 사이의 의존 관계를 확인하지 않는다.
- 근거: 위 재현 결과와 컴파일러 소스. 소스 경로는 Avocet 컴파일러 저장소 기준이다.
- 명세 근거: EBNF 설명과 §2 Constant: 상수는 컴파일 시점에 정해지는 식이어야 한다. 순환하는 상수에는 값이 없다.

## 범위

### 포함

- 위 증상의 수정과 회귀 케이스 통과.

### 제외

- 이 문서에 적지 않은 새 문법이나 의미론의 추가.

## 관련 계약과 설계

- 명세: [압축 명세](../../spec/avocet-spec.md)
- 기존 회귀 케이스: [`testset/defects/const_cycle.avo`](../../../testset/defects/const_cycle.avo)

## 수정 계획

1. [x] 원인이 소스와 일치하는지 다시 확인하고 다른 백엔드의 영향을 조사한다.
2. [x] HIR에서 상수의 의존 그래프를 만들어 순환을 찾는다. 명세에 전용 코드가 없어 기대값은 `E4007`(상수가 아닌 식)로 두었다. 다른 코드로 정하면 JSON을 고친다.
3. [x] JIT, Debug, LLVM Release, WASM의 결과가 같은지 확인한다.
4. [x] 관련 문서와 이 계획의 결과를 갱신한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 재현 사례 | `language_defect_cases_e2e`의 `const_cycle` | JIT, Debug, LLVM Release, WASM에서 기대 결과와 일치 | 통과 |
| 관련 회귀 | `avocet-hir`의 `defect_rules_tests` | 모두 통과 | 통과 |

## 결과

[의존 순서](2026-12-28-const-forward-reference.md)를 정하는 그래프에서 순환을 찾는다. 순환마다 처음 선언된 상수에 `E4007`을 한 번 낸다. 순환을 쓰기만 하는 상수에는 진단을 반복하지 않는다. 전용 코드를 새로 만들지 않은 이유는 값을 정할 수 없는 초기화 식이라는 `E4007`의 뜻과 같기 때문이다. [`defect_rules_tests.rs`](../../../crates/avocet-hir/tests/defect_rules_tests.rs)가 자기 참조, 두 개와 세 개의 순환, 순환을 쓰는 상수를 확인한다.
