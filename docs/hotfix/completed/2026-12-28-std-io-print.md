# Hotfix: `std.io.print`와 `std.io.println`이 없음

상태: `completed` | 담당: `Claude` | 작성일: `2026-12-28` | 완료일: `2026-12-29`

심각도: `S4` | 진단 항목: `IMP-8` | 대상: Avocet 0.1.7, Windows x86-64

## 문제

### 현재 동작

`std.io.println("x")`를 `E4002`(모듈에 없는 함수)로 거부한다. 전역 `println`은 동작한다.

### 기대 동작

전역 함수와 같은 출력을 낸다.

### 재현

케이스: [`testset/defects/std_io_print.avo`](../../../testset/defects/std_io_print.avo)

```avocet
use std.io

test "std.io writes standard output" {
    io.print("a")
    std.io.println(1)
}
```

```text
avocet test --offline testset/defects/std_io_print.avo
```

```text
test "std.io writes standard output" ... FAILED
error[E4002]: Unknown function 'println' in module 'std.io'.
  --> std_io_print.avo:5:12
   | std.io.println(1)
   = did you mean 'std.io.eprintln'?
error[E4002]: Unknown function 'print' in module 'std.io'.
  --> std_io_print.avo:4:8
   | io.print("a")
   = did you mean 'std.io.eprint'?
```

`run`은 케이스의 테스트 본문을 `main`으로 옮겨 실행한 결과다.

| 명령 | 결과 |
| --- | --- |
| `avocet check` | `E4002` |
| `avocet test` (JIT) | `E4002` |
| `avocet run` (Debug) | `E4002` |
| `avocet test`, 소스 `569390a` 빌드 | `E4002` |

### 우회 방법

다음 코드는 같은 컴파일러에서 통과한다.

```avocet
test "workaround" {
    print("a")
    println(1)
}
```

## 영향과 원인

- 영향받는 타깃: 위 표에서 확인한 네이티브 경로. LLVM Release는 확인하지 않았다. WASM은 확인하지 않았다.
- 원인 판단(확인): `crates/avocet-hir/src/lower/std_sys.rs`의 `std.io` 함수 목록에 `eprint`, `eprintln`, `read_line`만 있다.
- 근거: 위 재현 결과와 컴파일러 소스. 소스 경로는 Avocet 컴파일러 저장소의 커밋 `569390a` 기준이다.
- 명세 근거: §2 Core Library, `std.io`: “`print(value)` and `println(value)` write standard output”.

## 범위

### 포함

- 위 증상의 수정과 회귀 케이스 통과.

### 제외

- 이 문서에 적지 않은 새 문법이나 의미론의 추가.

## 관련 계약과 설계

- 명세: [압축 명세](../../spec/avocet-spec.md)
- 기존 회귀 케이스: [`testset/defects/std_io_print.avo`](../../../testset/defects/std_io_print.avo)

## 수정 계획

1. [x] 원인이 소스와 일치하는지 다시 확인하고 다른 백엔드의 영향을 조사한다.
2. [x] 목록에 두 함수를 추가하고 전역 `print`, `println`과 같은 경로로 낮춘다. 전역으로만 제공할 계획이면 명세의 표를 고친다.
3. [x] JIT, Debug, LLVM Release, WASM의 결과가 같은지 확인한다.
4. [x] 관련 문서와 이 계획의 결과를 갱신한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 재현 사례 | `language_defect_cases_e2e`의 `std_io_print` | JIT, Debug, LLVM Release, WASM에서 기대 결과와 일치 | 통과 |
| 관련 회귀 | `avocet-hir`의 `defect_rules_tests`, `avocet-lsp` 전체 | 모두 통과 | 통과 |

## 결과

명세의 `std.io` 표에 있는 두 함수가 구현 목록에 없었다. 전역 함수의 검사를 `check_print_call`로 분리해 두 이름이 함께 쓴다. [`defect_rules_tests.rs`](../../../crates/avocet-hir/tests/defect_rules_tests.rs)가 별칭과 전체 경로, 출력할 수 없는 값을 확인한다.
