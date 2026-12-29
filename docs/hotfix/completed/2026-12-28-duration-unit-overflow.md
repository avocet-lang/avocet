# Hotfix: `time.sec`와 `time.ms`가 큰 값을 잘못된 기간으로 바꿈

상태: `completed` | 담당: `Claude` | 작성일: `2026-12-28` | 완료일: `2026-12-29`

심각도: `S2` | 진단 항목: `STD-2` | 대상: Avocet 0.1.7, Windows x86-64

## 문제

### 현재 동작

`time.sec(9223372036854775807)`이 `-1s`가 된다. 긴 제한 시간이 음수가 되어 `sleep`이 바로 끝날 수 있다.

### 기대 동작

나노초로 나타낼 수 없는 입력은 `E3021`로 트랩한다.

### 재현

케이스: [`testset/defects/duration_unit_overflow.avo`](../../../testset/defects/duration_unit_overflow.avo)

```avocet
use std.time

test "seconds past the nanosecond range trap" {
    let limit = time.sec(9223372036854775807)
    assert limit < time.sec(0)
}

test "milliseconds past the nanosecond range trap" {
    let limit = time.ms(9223372036854775807)
    assert limit < time.sec(0)
}

test "the largest whole second count is accepted" {
    assert time.sec(9223372036).as_secs() == 9223372036
}
```

```text
avocet test --offline testset/defects/duration_unit_overflow.avo
```

```text
test "seconds past the nanosecond range trap" ... ok
test "milliseconds past the nanosecond range trap" ... ok
test "the largest whole second count is accepted" ... ok
```

케이스의 테스트 본문을 `main`으로 옮겨 네이티브로 실행한 결과다.

| 명령 | 결과 |
| --- | --- |
| `avocet check` | 통과 |
| `avocet run` (Debug) | 정상 종료(트랩 없음) |
| `avocet run --release` | 정상 종료(트랩 없음) |

## 영향과 원인

- 영향받는 타깃: 위 표에서 확인한 네이티브 경로. WASM은 확인하지 않았다.
- 원인 판단(확인): `crates/avocet-codegen-cranelift/src/support/sys.rs`의 `SysOp::Scale`이 단위를 곱할 때 검사 없는 `imul_imm`을 쓴다.
- 근거: 위 재현 결과와 컴파일러 소스. 소스 경로는 Avocet 컴파일러 저장소 기준이다.
- 명세 근거: §2 `std.time`: `sec(n)`은 `n`초의 기간을 만든다. §4: 정수 연산의 오버플로는 `E3021`이다. 생성 함수의 범위 밖 입력은 명세에 직접 적혀 있지 않다.

## 범위

### 포함

- 위 증상의 수정과 회귀 케이스 통과.

### 제외

- 이 문서에 적지 않은 새 문법이나 의미론의 추가.

## 관련 계약과 설계

- 명세: [압축 명세](../../spec/avocet-spec.md)
- 기존 회귀 케이스: [`testset/defects/duration_unit_overflow.avo`](../../../testset/defects/duration_unit_overflow.avo)

## 수정 계획

1. [x] 원인이 소스와 일치하는지 다시 확인하고 다른 백엔드의 영향을 조사한다.
2. [x] 단위 곱셈에 검사를 넣는다. [`Duration` 산술](2026-12-28-duration-arithmetic-overflow.md)과 함께 규칙을 정한다. 포화하는 `secs_f64`의 규칙도 명세에 적는다.
3. [x] JIT, Debug, LLVM Release, WASM의 결과가 같은지 확인한다.
4. [x] 관련 문서와 이 계획의 결과를 갱신한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 재현 사례 | `language_defect_cases_e2e`의 `duration_unit_overflow` | JIT, Debug, LLVM Release, WASM에서 기대 결과와 일치 | 통과 |
| 관련 회귀 | `language_defect_cases_e2e`의 `edges::duration_units`, `stdlib_fs_time_e2e`, `memory_optional_time_values_e2e` | 모두 통과 | 통과 |

## 결과

[`Duration` 산술](2026-12-28-duration-arithmetic-overflow.md)과 같은 방법으로 고쳤다. 단위의 곱셈을 MIR에서 검사하는 `i64` 곱셈으로 낮춘다.

`secs_f64`는 포화하고 NaN은 0이 되는 현재 동작을 유지하고, 이 규칙을 두 명세에 적었다. [`duration_units.avo`](../../../crates/avocet-cli/tests/defect_edges/duration_units.avo)가 단위마다 가장 큰 값과 그다음 값, `secs_f64`의 포화를 네 백엔드에서 확인한다.
