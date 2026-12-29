# Hotfix: 시프트가 덧셈보다 늦게 묶임

상태: `completed` | 담당: `Claude` | 작성일: `2026-12-28` | 완료일: `2026-12-28`

심각도: `S2` | 진단 항목: `PAR-1` | 대상: Avocet 0.1.7, Windows x86-64

## 문제

### 현재 동작

`1 + 2 << 3`을 `(1 + 2) << 3`으로 계산해 24를 낸다. 진단은 없다.

### 기대 동작

등록할 때는 압축 명세에 따라 `1 + (2 << 3)`으로 묶어 17이 된다고 보았다. 2026-12-28에 현재 동작인 24가 옳다고 결정했다.

### 재현

케이스: [`testset/defects/shift_precedence.avo`](../../../testset/defects/shift_precedence.avo). 아래는 결정 전의 기대값이다.

```avocet
fn header_size(base: i64, words: i64) -> i64 {
    return base + words << 3
}

test "shift binds tighter than addition" {
    assert header_size(1, 2) == 17
}

test "shift binds tighter than subtraction on its right" {
    assert 1 << 3 - 1 == 7
}
```

```text
avocet test --offline testset/defects/shift_precedence.avo
```

```text
test "shift binds tighter than addition" ... FAILED
test "shift binds tighter than subtraction on its right" ... FAILED
error[E3099]: Assertion failed in test "shift binds tighter than addition": assert header_size(1, 2) == 17.
  --> shift_precedence.avo:6:5
   | assert header_size(1, 2) == 17
   = assertion evaluated to false
error[E3099]: Assertion failed in test "shift binds tighter than subtraction on its right": assert 1 << 3 - 1 == 7.
  --> shift_precedence.avo:10:5
   | assert 1 << 3 - 1 == 7
   = assertion evaluated to false
```

케이스의 테스트 본문을 `main`으로 옮겨 네이티브로 실행한 결과다.

| 명령 | 결과 |
| --- | --- |
| `avocet check` | 통과 |
| `avocet run` (Debug) | 단언 실패 |
| `avocet run --release` | 단언 실패 |

### 우회 방법

다음 코드는 같은 컴파일러에서 통과한다.

```avocet
test "workaround" {
    assert 1 + (2 << 3) == 17
}
```

## 영향과 원인

- 영향받는 타깃: 구문 분석이므로 모든 타깃. WASM은 확인하지 않았다.
- 원인 판단(확인): `crates/avocet-parser/src/parser.rs`의 `peek_infix_op`가 `<<`와 `>>`에 55, `+`와 `-`에 60을 준다. **RFC-0022의 우선순위 표와 EBNF는 구현과 같고 명세와 반대다.** 명세를 고치기로 결정했다.
- 근거: 위 재현 결과와 컴파일러 소스. 소스 경로는 Avocet 컴파일러 저장소 기준이다.
- 명세 근거: §4 산술: “shifts bind tighter than addition”. 한국어 명세도 “시프트는 덧셈보다 우선”이라고 적는다.

## 범위

### 포함

- 위 증상의 수정과 회귀 케이스 통과.

### 제외

- 이 문서에 적지 않은 새 문법이나 의미론의 추가.

## 관련 계약과 설계

- 명세: [압축 명세](../../spec/avocet-spec.md)
- 기존 회귀 케이스: [`testset/defects/shift_precedence.avo`](../../../testset/defects/shift_precedence.avo). 아래는 결정 전의 기대값이다.

## 수정 계획

1. [x] 원인이 소스와 일치하는지 다시 확인하고 다른 백엔드의 영향을 조사한다.
2. [x] RFC-0022에 맞춰 두 명세와 이 케이스의 기대값을 고친다.
3. [x] JIT, Debug, LLVM Release, WASM의 결과가 같은지 확인한다.
4. [x] 관련 문서와 이 계획의 결과를 갱신한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 재현 사례 | `avocet test --offline testset/defects/shift_precedence.avo` | 고친 기대값(24, 4)으로 통과 | 통과 |
| 백엔드 일치 | 같은 식을 Debug, LLVM Release, WASM으로 실행 | 같은 출력 | 통과 |
| 관련 회귀 | `avocet-parser`, CLI의 `numerics_*` | 모두 통과 | 통과 |

## 결과

- 컴파일러는 바꾸지 않았다. [RFC-0022](../../rfcs/0022-unified-numeric-operations-and-arithmetic-semantics.md)의 우선순위 표와 같게 동작한다.
- 영문·한국어 압축 명세에서 시프트가 덧셈과 뺄셈보다 우선순위가 낮다고 고쳤다.
- EBNF는 `&`, `^`, `|`를 비교보다 늦게 묶는 것으로 적어 RFC, 압축 명세, 구현과 모두 달랐다. 규칙의 순서를 함께 고쳤다.
- [`numeric_w5.avo`](../../../tests/ui/pass/numeric_w5.avo)에 우선순위 테스트를 추가했다.

이후 관련 범위의 회귀를 통과했다. [회귀 검증](../../reports/release-validation/0.1.8-hotfix-regression-2.md)
