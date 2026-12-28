# Hotfix: 시프트가 덧셈보다 늦게 묶임

상태: `draft` | 담당: `미정` | 작성일: `2026-12-28`

심각도: `S2` | 진단 항목: `PAR-1` | 대상: Avocet 0.1.7, Windows x86-64

## 문제

### 현재 동작

`1 + 2 << 3`을 `(1 + 2) << 3`으로 계산해 24를 낸다. 진단은 없다.

### 기대 동작

`1 + (2 << 3)`으로 묶어 17이 된다.

### 재현

케이스: [`testset/defects/shift_precedence.avo`](../../testset/defects/shift_precedence.avo)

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
- 원인 판단(확인): `crates/avocet-parser/src/parser.rs`의 `peek_infix_op`가 `<<`와 `>>`에 55, `+`와 `-`에 60을 준다. **RFC-0022의 우선순위 표와 EBNF는 구현과 같고 명세와 반대다.** 명세와 RFC 중 어느 쪽을 고칠지 먼저 정해야 한다.
- 근거: 위 재현 결과와 컴파일러 소스. 소스 경로는 Avocet 컴파일러 저장소 기준이다.
- 명세 근거: §4 산술: “shifts bind tighter than addition”. 한국어 명세도 “시프트는 덧셈보다 우선”이라고 적는다.

## 범위

### 포함

- 위 증상의 수정과 회귀 케이스 통과.

### 제외

- 이 문서에 적지 않은 새 문법이나 의미론의 추가.

## 관련 계약과 설계

- 명세: [압축 명세](../spec/avocet-spec.md)
- 기존 회귀 케이스: [`testset/defects/shift_precedence.avo`](../../testset/defects/shift_precedence.avo)

## 수정 계획

1. [ ] 원인이 소스와 일치하는지 다시 확인하고 다른 백엔드의 영향을 조사한다.
2. [ ] 명세를 따르기로 하면 시프트의 결합 강도를 덧셈과 곱셈 사이로 옮기고 RFC-0022와 EBNF를 고친다. RFC를 따르기로 하면 두 명세와 이 케이스의 기대값을 고친다.
3. [ ] JIT, Debug, LLVM Release, WASM의 결과가 같은지 확인한다.
4. [ ] 관련 문서와 이 계획의 결과를 갱신한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 재현 사례 | `avocet run --offline -- testset/defects` | 컴파일 성공, “shift binds tighter than addition” 통과, “shift binds tighter than subtraction on its right” 통과 | 미실행 |
| 관련 회귀 | `avocet run --offline`과 컴파일러 저장소의 테스트 | 기존 케이스 모두 통과 | 미실행 |

## 결과

구현 전이다.
