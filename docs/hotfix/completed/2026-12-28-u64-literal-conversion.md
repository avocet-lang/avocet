# Hotfix: 변환 함수에 `i64` 범위를 넘는 리터럴을 쓸 수 없음

상태: `completed` | 담당: `Claude` | 작성일: `2026-12-28` | 완료일: `2026-12-29`

심각도: `S4` | 진단 항목: `IMP-6` | 대상: Avocet 0.1.7, Windows x86-64

## 문제

### 현재 동작

명세의 예 `f64(18446744073709551615)`를 `E4001`(`i64`에 맞지 않음)로 거부한다. `u64(18446744073709551615)`와 `f32(...)`도 같다.

### 기대 동작

명세의 예와 같은 값을 낸다.

### 재현

케이스: [`testset/defects/u64_literal_conversion.avo`](../../../testset/defects/u64_literal_conversion.avo)

```avocet
test "a u64 literal converts to f64" {
    assert f64(18446744073709551615) == 18446744073709551616.0
}

test "a u64 literal converts to u64" {
    let max: u64 = 18446744073709551615
    assert u64(18446744073709551615) == max
}
```

```text
avocet test --offline testset/defects/u64_literal_conversion.avo
```

```text
test "a u64 literal converts to f64" ... FAILED
test "a u64 literal converts to u64" ... FAILED
error[E4001]: Integer literal '18446744073709551615' does not fit in 'i64' (-9223372036854775808..=9223372036854775807).
  --> u64_literal_conversion.avo:2:16
   | assert f64(18446744073709551615) == 18446744073709551616.0
   = out of range for 'i64'
error[E4001]: Integer literal '18446744073709551615' does not fit in 'i64' (-9223372036854775808..=9223372036854775807).
  --> u64_literal_conversion.avo:7:16
   | assert u64(18446744073709551615) == max
   = out of range for 'i64'
```

`run`은 케이스의 테스트 본문을 `main`으로 옮겨 실행한 결과다.

| 명령 | 결과 |
| --- | --- |
| `avocet check` | `E4001` |
| `avocet test` (JIT) | `E4001` |
| `avocet run` (Debug) | `E4001` |
| `avocet test`, 소스 `569390a` 빌드 | `E4001` |

### 우회 방법

다음 코드는 같은 컴파일러에서 통과한다.

```avocet
test "workaround" {
    let max: u64 = 18446744073709551615
    assert f64(max) == 18446744073709551616.0
}
```

## 영향과 원인

- 영향받는 타깃: 위 표에서 확인한 네이티브 경로. LLVM Release는 확인하지 않았다. WASM은 확인하지 않았다.
- 원인 판단(가설): 변환 함수의 인자를 기대 타입 없이 검사해 리터럴이 기본 타입 `i64`로 정해지는 것으로 보인다. 범위 검사는 `crates/avocet-hir/src/lower.rs`에 있다.
- 근거: 위 재현 결과. 소스에서 원인을 끝까지 추적하지는 않았다. 소스 경로는 Avocet 컴파일러 저장소의 커밋 `569390a` 기준이다.
- 확인한 원인: `check_cast`가 인자를 기대 타입 없이 검사해 기본 타입 `i64`의 범위 검사가 `E4001`을 낸다.
- 명세 근거: §5: “`f64(18446744073709551615)` is `18446744073709551616.0`”. 명세가 직접 든 예다.

## 범위

### 포함

- 위 증상의 수정과 회귀 케이스 통과.

### 제외

- 이 문서에 적지 않은 새 문법이나 의미론의 추가.

## 관련 계약과 설계

- 명세: [압축 명세](../../spec/avocet-spec.md)
- 기존 회귀 케이스: [`testset/defects/u64_literal_conversion.avo`](../../../testset/defects/u64_literal_conversion.avo)

## 수정 계획

1. [x] 가설로 적은 원인을 디버거나 중간 표현 출력으로 확인하고 다른 백엔드의 영향을 조사한다.
2. [x] 변환 함수의 인자가 정수 리터럴이고 `i64`에 맞지 않으면 `u64`로 정한다.
3. [x] JIT, Debug, LLVM Release, WASM의 결과가 같은지 확인한다.
4. [x] 관련 문서와 이 계획의 결과를 갱신한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 재현 사례 | `language_defect_cases_e2e`의 `u64_literal_conversion` | JIT, Debug, LLVM Release, WASM에서 기대 결과와 일치 | 통과 |
| 관련 회귀 | `avocet-hir`의 `defect_rules_tests`, `numerics` 관련 e2e | 모두 통과 | 통과 |

## 결과

변환 함수의 인자는 기대 타입 없이 검사하므로 리터럴이 `i64`가 되고 범위 검사에서 거부됐다. 인자가 `i64`의 최댓값보다 큰 정수 리터럴이면 `u64`를 기대 타입으로 넘긴다. 작은 리터럴의 타입은 바뀌지 않는다. [`defect_rules_tests.rs`](../../../crates/avocet-hir/tests/defect_rules_tests.rs)가 `f32`, `u64` 변환과 `i64`의 경계를 확인한다.
