# Hotfix: 비트 연산식의 리터럴이 기대 타입을 받지 못함

상태: `completed` | 담당: `Claude` | 작성일: `2026-12-28` | 완료일: `2026-12-29`

심각도: `S4` | 진단 항목: `TYP-1` | 대상: Avocet 0.1.7, Windows x86-64

## 문제

### 현재 동작

`let mask: u8 = 1 << 3`과 `const MASK: u8 = ~5`를 `i64`로 추론해 `E4001`로 거부한다. `&`, `^`, `|`도 같다.

### 기대 동작

사칙연산과 같이 기대 타입을 피연산자 리터럴에 전달한다.

### 재현

케이스: [`testset/defects/bitwise_literal_expected_type.avo`](../../../testset/defects/bitwise_literal_expected_type.avo)

```avocet
const LOW_BITS: u8 = 7 & 3

test "bitwise literals take the declared width" {
    let flag: u8 = 1 << 3
    let inverted: u8 = ~5
    let merged: u8 = 6 | 1
    assert LOW_BITS == 3
    assert flag == 8
    assert inverted == 250
    assert merged == 7
}
```

```text
avocet test --offline testset/defects/bitwise_literal_expected_type.avo
```

```text
error[E4001]: Type mismatch in constant value: expected 'u8', found 'i64'. Avocet forbids implicit numeric casts; convert explicitly with 'u8(...)'.
  --> bitwise_literal_expected_type.avo:1:22
   | const LOW_BITS: u8 = 7 & 3
   = expected 'u8', found 'i64'
error[E4001]: Type mismatch in variable initializer: expected 'u8', found 'i64'. Avocet forbids implicit numeric casts; convert explicitly with 'u8(...)'.
  --> bitwise_literal_expected_type.avo:4:20
   | let flag: u8 = 1 << 3
   = expected 'u8', found 'i64'
```

케이스의 테스트 본문을 `main`으로 옮겨 네이티브로 실행한 결과다.

| 명령 | 결과 |
| --- | --- |
| `avocet check` | E4001 |
| `avocet run` (Debug) | E4001 |

### 우회 방법

다음 코드는 같은 컴파일러에서 통과한다.

```avocet
test "workaround" {
    let one: u8 = 1
    let five: u8 = 5
    assert one << 3 == 8
    assert ~five == 250
}
```

## 영향과 원인

- 영향받는 타깃: 타입 검사를 거치는 모든 타깃. LLVM Release는 확인하지 않았다. WASM은 확인하지 않았다.
- 원인 판단(가설): `crates/avocet-hir/src/lower.rs`에서 산술 연산과 달리 `BitNot`, 비트 연산, 시프트의 리터럴 피연산자에 기대 타입이 전달되지 않는 것으로 보인다.
- 근거: 위 재현 결과. 소스에서 원인을 끝까지 추적하지는 않았다. 소스 경로는 Avocet 컴파일러 저장소 기준이다.
- 확인한 원인: `check_expr`의 단항 `BitNot`과 이항 비트 연산 분기가 피연산자를 기대 타입 없이 검사한다.
- 명세 근거: §2 Primitives: 정수 리터럴은 자신의 타입에 맞아야 한다. §4: 비트 연산은 왼쪽 피연산자의 선언된 폭으로 동작한다. `let a: u8 = 6 * 3`은 이미 `u8`로 계산된다.

## 범위

### 포함

- 위 증상의 수정과 회귀 케이스 통과.

### 제외

- 이 문서에 적지 않은 새 문법이나 의미론의 추가.

## 관련 계약과 설계

- 명세: [압축 명세](../../spec/avocet-spec.md)
- 기존 회귀 케이스: [`testset/defects/bitwise_literal_expected_type.avo`](../../../testset/defects/bitwise_literal_expected_type.avo)

## 수정 계획

1. [x] 가설로 적은 원인을 디버거나 중간 표현 출력으로 확인하고 다른 백엔드의 영향을 조사한다.
2. [x] `~`, `&`, `^`, `|`의 두 피연산자와 시프트의 왼쪽 피연산자에 기대 타입을 전달한다. 시프트 횟수에는 전달하지 않는다.
3. [x] JIT, Debug, LLVM Release, WASM의 결과가 같은지 확인한다.
4. [x] 관련 문서와 이 계획의 결과를 갱신한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 재현 사례 | `language_defect_cases_e2e`의 `bitwise_literal_expected_type` | JIT, Debug, LLVM Release, WASM에서 기대 결과와 일치 | 통과 |
| 관련 회귀 | `avocet-hir`의 `defect_rules_tests`, `language_defect_cases_e2e`의 `edges::bitwise_widths` | 모두 통과 | 통과 |

## 결과

산술 연산은 기대 타입을 피연산자에 넘기지만 `~`, `&`, `|`, `^`, 시프트는 넘기지 않아 리터럴이 `i64`가 됐다. 이제 `~`의 피연산자, 비트 연산의 두 피연산자, 시프트의 왼쪽에 넘긴다. 시프트 횟수에는 넘기지 않는다.

[`bitwise_widths.avo`](../../../crates/avocet-cli/tests/defect_edges/bitwise_widths.avo)가 상수, 필드, 인자, 복합 대입과 기대 타입이 없는 경우를 확인하고, [`defect_rules_tests.rs`](../../../crates/avocet-hir/tests/defect_rules_tests.rs)가 폭을 넘는 리터럴의 `E4001`을 확인한다.
