# Hotfix: `println(duration)`을 거부함

상태: `completed` | 담당: `Claude` | 작성일: `2026-12-28` | 완료일: `2026-12-29`

심각도: `S4` | 진단 항목: `STD-3` | 대상: Avocet 0.1.7, Windows x86-64

## 문제

### 현재 동작

`println(d)`가 `E4001`이다. `println("{d}")`는 동작한다.

### 기대 동작

보간과 같은 문자열을 출력한다.

### 재현

케이스: [`testset/defects/duration_direct_output.avo`](../../../testset/defects/duration_direct_output.avo)

```avocet
use std.time

test "a duration prints like its interpolation" {
    let elapsed = time.ms(1500)
    assert "{elapsed}" == "1.5s"
    println(elapsed)
}
```

```text
avocet test --offline testset/defects/duration_direct_output.avo
```

```text
test "a duration prints like its interpolation" ... FAILED
error[E4001]: Cannot print value of type 'std.time.Duration' in print output; expected str, a number, bool, or a type that implements 'Display'.
  --> duration_direct_output.avo:6:13
   | println(elapsed)
   = implement 'Display' with 'fn show(self) -> str'
```

케이스의 테스트 본문을 `main`으로 옮겨 네이티브로 실행한 결과다.

| 명령 | 결과 |
| --- | --- |
| `avocet check` | E4001 |
| `avocet run` (Debug) | E4001 |

### 우회 방법

다음 코드는 같은 컴파일러에서 통과한다.

```avocet
use std.time

test "workaround" {
    let d = time.ms(1500)
    println("{d}")
}
```

## 영향과 원인

- 영향받는 타깃: 위 표에서 확인한 네이티브 경로. LLVM Release는 확인하지 않았다. WASM은 확인하지 않았다.
- 원인 판단(가설): `crates/avocet-hir/src/lower.rs`의 `check_printable_value`가 보간과 직접 출력에 다른 타입 목록을 쓰는 것으로 보인다.
- 근거: 위 재현 결과. 소스에서 원인을 끝까지 추적하지는 않았다. 소스 경로는 Avocet 컴파일러 저장소 기준이다.
- 확인한 원인: 보간 분기만 `Duration`을 `to_str` 호출로 바꾸고, 직접 출력은 바꾸지 않은 값을 출력 가능 타입 목록과 비교한다.
- 명세 근거: §2 Strings and Standard Output: “These rules apply both to direct output and to `{value}` interpolation”. `Duration`은 `"{d}"`로 `1.5s`를 낸다.

## 범위

### 포함

- 위 증상의 수정과 회귀 케이스 통과.

### 제외

- 이 문서에 적지 않은 새 문법이나 의미론의 추가.

## 관련 계약과 설계

- 명세: [압축 명세](../../spec/avocet-spec.md)
- 기존 회귀 케이스: [`testset/defects/duration_direct_output.avo`](../../../testset/defects/duration_direct_output.avo)

## 수정 계획

1. [x] 가설로 적은 원인을 디버거나 중간 표현 출력으로 확인하고 다른 백엔드의 영향을 조사한다.
2. [x] 두 경로가 같은 출력 가능 판정과 형식화를 쓰게 한다.
3. [x] JIT, Debug, LLVM Release, WASM의 결과가 같은지 확인한다.
4. [x] 관련 문서와 이 계획의 결과를 갱신한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 재현 사례 | `language_defect_cases_e2e`의 `duration_direct_output` | JIT, Debug, LLVM Release, WASM에서 기대 결과와 일치 | 통과 |
| 관련 회귀 | `language_defect_cases_e2e` 전체 | 모두 통과 | 통과 |

## 결과

`Duration`을 문자열로 바꾸는 단계가 보간에만 있었다. 직접 출력과 보간이 함께 쓰는 `check_printable_value`로 옮겨 두 경로의 판정과 형식을 하나로 만들었다. 보간의 결과는 바뀌지 않는다.
