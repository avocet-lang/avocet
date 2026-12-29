# Hotfix: 실수를 `i64`로 바꿀 때 범위를 검사하지 않음

상태: `completed` | 담당: `Claude` | 작성일: `2026-12-28` | 완료일: `2026-12-29`

심각도: `S2` | 진단 항목: `NUM-3` | 대상: Avocet 0.1.7, Windows x86-64

## 문제

### 현재 동작

`i64(1e19)`는 `9223372036854775807`, `i64(NaN)`은 `0`이 된다. 진단은 없다. `i32`, `i8`, `u64`로 바꾸면 범위 밖에서 `E3021`이다.

### 기대 동작

범위 밖과 NaN에서 `E3021`로 트랩한다.

### 재현

케이스: [`testset/defects/float_to_i64_range.avo`](../../../testset/defects/float_to_i64_range.avo)

```avocet
fn to_ticks(seconds: f64) -> i64 {
    return i64(seconds)
}

test "a float above the i64 range traps" {
    let ticks = to_ticks(1e19)
    assert ticks == 0
}

test "nan has no i64 value" {
    let zero = 0.0
    assert to_ticks(zero / zero) == 1
}

test "nan has no i32 value" {
    let zero = 0.0
    assert i32(zero / zero) == 1
}

test "a float inside the range truncates toward zero" {
    assert to_ticks(-2.9) == -2
}
```

```text
avocet test --offline testset/defects/float_to_i64_range.avo
```

```text
test "a float above the i64 range traps" ... FAILED
test "nan has no i64 value" ... FAILED
test "nan has no i32 value" ... FAILED
test "a float inside the range truncates toward zero" ... ok
error[E3099]: Assertion failed in test "a float above the i64 range traps": assert ticks == 0.
  --> float_to_i64_range.avo:7:5
   | assert ticks == 0
   = assertion evaluated to false
error[E3099]: Assertion failed in test "nan has no i64 value": assert to_ticks(zero / zero) == 1.
  --> float_to_i64_range.avo:12:5
   | assert to_ticks(zero / zero) == 1
   = assertion evaluated to false
```

케이스의 테스트 본문을 `main`으로 옮겨 네이티브로 실행한 결과다.

| 명령 | 결과 |
| --- | --- |
| `avocet check` | 통과 |
| `avocet run` (Debug) | 단언 실패; 정상 종료(트랩 없음) |
| `avocet run --release` | 단언 실패; 정상 종료(트랩 없음) |

## 영향과 원인

- 영향받는 타깃: 위 표에서 확인한 네이티브 경로. WASM은 확인하지 않았다.
- 원인 판단(확인): `crates/avocet-codegen-cranelift/src/jit.rs`의 숫자 변환은 `fcvt_to_sint_sat`으로 포화시킨 뒤 `narrow_int_range()`가 있는 타입만 검사한다. `i64`는 이 범위가 없다. 폭이 좁은 타입도 NaN이 먼저 0이 되므로 검사를 통과한다.
- 근거: 위 재현 결과와 컴파일러 소스. 소스 경로는 Avocet 컴파일러 저장소 기준이다.
- 명세 근거: §2 Primitives: “Integer arithmetic and integer conversions (including 64-bit signed/unsigned and float-to-`u64`) are range checked”.

## 범위

### 포함

- 위 증상의 수정과 회귀 케이스 통과.

### 제외

- 이 문서에 적지 않은 새 문법이나 의미론의 추가.

## 관련 계약과 설계

- 명세: [압축 명세](../../spec/avocet-spec.md)
- 기존 회귀 케이스: [`testset/defects/float_to_i64_range.avo`](../../../testset/defects/float_to_i64_range.avo)

## 수정 계획

1. [x] 원인이 소스와 일치하는지 다시 확인하고 다른 백엔드의 영향을 조사한다.
2. [x] `u64`처럼 변환 전에 실수 값을 비교해 검사한다. 좁은 정수 타입의 NaN도 같은 검사로 막는다. LLVM과 WASM도 확인한다.
3. [x] JIT, Debug, LLVM Release, WASM의 결과가 같은지 확인한다.
4. [x] 관련 문서와 이 계획의 결과를 갱신한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 재현 사례 | `language_defect_cases_e2e`의 `float_to_i64_range` | JIT, Debug, LLVM Release, WASM에서 기대 결과와 일치 | 통과 |
| 관련 회귀 | `avocet-hir`의 `defect_rules_tests`, `language_defect_cases_e2e`의 `edges::float_to_integer`, `numerics_typed_numeric_conversion_e2e`, `wasm_cli_e2e`의 `numeric_contract_matches_native_on_wasm32_wasip2` | 모두 통과 | 통과 |

## 결과

원인은 가설대로였다. 네이티브는 포화 변환 뒤에 좁은 타입만 검사했다. 이제 변환하기 전에 실수 값을 64비트 범위와 비교한다. NaN은 비교가 거짓이 되므로 따로 다루지 않아도 트랩한다. 좁은 타입은 변환한 정수를 한 번 더 검사한다. LLVM, WASM과 상수 평가에도 같은 결함이 있어 함께 고쳤다. WASM은 `u64` 변환도 검사하지 않았다.

`tests/wasm/numeric_contract.avo`는 포화한 결과를 출력하고 있었다. 명세에 어긋나는 기대값이므로 범위 안의 값으로 바꿨다. [`float_to_integer.avo`](../../../crates/avocet-cli/tests/defect_edges/float_to_integer.avo)가 각 범위의 끝값과 트랩을 네 백엔드에서 확인한다. 이 파일부터 `// E3021` 주석 다음의 테스트는 그 코드로 트랩해야 통과한다.
