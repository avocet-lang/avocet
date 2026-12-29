# Hotfix: `Duration`의 덧셈과 뺄셈이 넘치면 부호가 바뀜

상태: `completed` | 담당: `Claude` | 작성일: `2026-12-28` | 완료일: `2026-12-29`

심각도: `S2` | 진단 항목: `STD-2` | 대상: Avocet 0.1.7, Windows x86-64

## 문제

### 현재 동작

JIT와 Debug에서 가장 긴 기간에 1ns를 더하면 가장 짧은 음수 기간이 된다. **Release는 같은 `+`와 `-`를 `E3021`로 트랩하므로 백엔드마다 결과가 다르다.** `mul`은 Release에서도 순환한다. JIT에서는 `abs`와 `Instant.plus`도 순환한다.

### 기대 동작

`div`와 같이 `E3021`로 트랩한다.

### 재현

케이스: [`testset/defects/duration_arithmetic_overflow.avo`](../../../testset/defects/duration_arithmetic_overflow.avo)

```avocet
use std.time

test "adding past the longest duration traps" {
    let longest = time.ns(9223372036854775807)
    assert longest + time.ns(1) < longest
}

test "subtracting past the shortest duration traps" {
    let shortest = time.ns(-9223372036854775808)
    assert shortest - time.ns(1) > shortest
}

test "multiplying past the longest duration traps" {
    let longest = time.ns(9223372036854775807)
    assert longest.mul(2) < longest
}

test "durations in range add up" {
    assert time.ms(1) + time.us(500) == time.us(1500)
}
```

```text
avocet test --offline testset/defects/duration_arithmetic_overflow.avo
```

```text
test "adding past the longest duration traps" ... ok
test "subtracting past the shortest duration traps" ... ok
test "multiplying past the longest duration traps" ... ok
test "durations in range add up" ... ok
```

케이스의 테스트 본문을 `main`으로 옮겨 네이티브로 실행한 결과다.

| 명령 | 결과 |
| --- | --- |
| `avocet check` | 통과 |
| `avocet run` (Debug) | 정상 종료(트랩 없음) |
| `avocet run --release` | E3021; 정상 종료(트랩 없음) |

## 영향과 원인

- 영향받는 타깃: 위 표에서 확인한 네이티브 경로. WASM은 확인하지 않았다.
- 원인 판단(확인): `crates/avocet-codegen-cranelift/src/support/sys.rs`가 `Mul`, `abs`, `Plus`, `Since`를 검사 없는 `imul`, `ineg`, `iadd`, `isub`로 하강한다. 이항 `+`와 `-`도 결과가 순환한다.
- 근거: 위 재현 결과와 컴파일러 소스. 소스 경로는 Avocet 컴파일러 저장소 기준이다.
- 명세 근거: §4: `Duration`은 부호 있는 64비트 나노초이고 `div`는 넘치면 `E3021`이다. 백엔드는 정수 연산을 조용히 순환시키지 않아야 한다. 다만 명세는 `+`, `-`, `mul`, `abs`의 오버플로를 직접 적지 않는다.

## 범위

### 포함

- 위 증상의 수정과 회귀 케이스 통과.

### 제외

- 이 문서에 적지 않은 새 문법이나 의미론의 추가.

## 관련 계약과 설계

- 명세: [압축 명세](../../spec/avocet-spec.md)
- 기존 회귀 케이스: [`testset/defects/duration_arithmetic_overflow.avo`](../../../testset/defects/duration_arithmetic_overflow.avo)

## 수정 계획

1. [x] 원인이 소스와 일치하는지 다시 확인하고 다른 백엔드의 영향을 조사한다.
2. [x] 오버플로 규칙을 두 명세에 적고, `Duration.div`처럼 검사하는 정수 하강(`emit_checked_integer_binop`)을 쓴다.
3. [x] JIT, Debug, LLVM Release, WASM의 결과가 같은지 확인한다.
4. [x] 관련 문서와 이 계획의 결과를 갱신한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 재현 사례 | `language_defect_cases_e2e`의 `duration_arithmetic_overflow` | JIT, Debug, LLVM Release, WASM에서 기대 결과와 일치 | 통과 |
| 관련 회귀 | `language_defect_cases_e2e`의 `edges::duration_ranges`, `stdlib_duration_div_e2e`, `stdlib_fs_time_e2e` | 모두 통과 | 통과 |

## 결과

백엔드마다 따로 만든 검사 없는 연산이 원인이었다. 이제 MIR이 이 연산을 검사하는 `i64` 연산으로 낮춘다. 정수와 같은 코드가 검사하므로 세 코드 생성기의 결과가 다를 수 없다. 쓰지 않게 된 백엔드별 연산은 지웠다.

명세에는 `div`의 규칙만 있었다. 나머지 연산도 같은 규칙을 따른다고 두 명세에 적었다. [`duration_ranges.avo`](../../../crates/avocet-cli/tests/defect_edges/duration_ranges.avo)가 범위의 끝값, 복합 대입, `abs`와 `Instant`의 트랩을 네 백엔드에서 확인한다.
