# Hotfix: 깊게 중첩한 블록에서 컴파일러가 비정상 종료함

상태: `completed` | 담당: `Claude` | 작성일: `2026-12-28` | 완료일: `2026-12-30`

심각도: `S1` | 진단 항목: `PAR-5` | 대상: Avocet 0.1.7, Windows x86-64

## 문제

### 현재 동작

`if` 블록을 수천 겹 중첩하면 `thread 'main' has overflowed its stack`으로 끝난다. 메서드 호출을 2,000번 이은 식도 같다. LSP나 MCP처럼 오래 실행하는 프로세스에서는 서버가 함께 종료될 수 있다(확인하지 않음).

### 기대 동작

컴파일하거나, 한도를 넘었다는 진단을 위치와 함께 낸다.

### 재현

케이스: [`testset/defects/deep_block_nesting.avo`](../../../testset/defects/deep_block_nesting.avo)

```avocet
test "deeply nested blocks compile" {
    let mut depth = 0
    if true { if true { ... 3,000겹 ... depth += 1 ... } }
    assert depth == 1
}
```

```text
avocet test --offline testset/defects/deep_block_nesting.avo
```

```text
thread 'main' has overflowed its stack
종료 코드 0xC00000FD
```

케이스의 테스트 본문을 `main`으로 옮겨 네이티브로 실행한 결과다.

| 명령 | 결과 |
| --- | --- |
| `avocet check` | 비정상 종료 |
| `avocet run` (Debug) | thread 'main' (31212) has overflowed its stack |

## 영향과 원인

- 영향받는 타깃: 구문 분석이므로 모든 타깃. LLVM Release는 확인하지 않았다. WASM은 확인하지 않았다.
- 원인 판단(가설): 구문 트리를 재귀로 순회하는 단계가 주 스레드의 스택을 소진하는 것으로 보인다. 괄호와 단항 연산자는 2,000겹에서도 통과한다.
- 근거: 위 재현 결과. 소스에서 원인을 끝까지 추적하지는 않았다. 소스 경로는 Avocet 컴파일러 저장소 기준이다.
- 명세 근거: 명세에 중첩 한도가 없다. 한도를 두더라도 진단 없이 종료해서는 안 된다.

## 범위

### 포함

- 위 증상의 수정과 회귀 케이스 통과.

### 제외

- 이 문서에 적지 않은 새 문법이나 의미론의 추가.

## 관련 계약과 설계

- 명세: [압축 명세](../../spec/avocet-spec.md)
- 기존 회귀 케이스: [`testset/defects/deep_block_nesting.avo`](../../../testset/defects/deep_block_nesting.avo)

## 수정 계획

1. [x] 가설로 적은 원인을 디버거나 중간 표현 출력으로 확인하고 다른 백엔드의 영향을 조사한다.
2. [x] 재귀 단계를 큰 스택의 스레드에서 실행하거나 스택을 늘려 가며 처리하고, 파서에 중첩 한도와 진단을 둔다. 한도를 정하면 JSON의 기대값을 해당 오류 코드로 바꾼다.
3. [x] JIT, Debug, LLVM Release, WASM의 결과가 같은지 확인한다.
4. [x] 관련 문서와 이 계획의 결과를 갱신한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 재현 사례 | `language_defect_cases_e2e`의 `deep_block_nesting` | JIT, Debug, LLVM Release, WASM에서 기대 결과와 일치 | 통과 |
| 관련 회귀 | `expression_tests`의 `code_nested_beyond_the_limit_is_one_error`, `fmt_tests`의 `fmt_finishes_for_deeply_nested_calls`, `cli_check_build_parity_e2e`의 `deeply_nested_code_compiles_or_is_an_error` | 모두 통과 | 통과 |
| 관련 회귀 | `avocet-parser`, `avocet-diag`, `avocet-mcp`, `avocet-lsp`의 전체 테스트, `avocet-cli`의 `cli_*` 테스트 | 모두 통과 | 통과 |

## 결과

문서의 가설이 맞았다. 파서뿐 아니라 HIR, MIR, 코드 생성도 트리를 재귀로 순회하며, 디버그 빌드 컴파일러는 한 단계에 최대 약 80KB의 스택을 쓴다. 단계마다 순회를 반복문으로 바꾸는 대신, 파서가 트리의 높이를 세어 8,192단계로 제한하고 그 높이에 충분한 스택(1GiB 예약, 실제 메모리는 쓴 만큼만)을 가진 스레드에서 컴파일한다. `a + b + c`나 메서드 사슬처럼 왼쪽으로 자라는 트리도 높이로 센다. 한도를 넘으면 그 위치에 `E1031` 하나를 내고 나머지는 읽지 않는다. 이 규칙을 명세에 추가했다.

측정하면서 같은 유형의 문제 두 가지를 더 찾아 고쳤다.

- 파서가 후위 연산자를 확인할 때마다 앞의 식 전체를 복사해, 긴 사슬의 시간이 길이의 제곱으로 늘었다.
- `avocet fmt`가 닫는 괄호만으로 100자를 넘는 줄에서 나눌 목록을 찾을 때 같은 목록을 두 번 탐색해, 한 단계마다 시간이 두 배가 되었다. 클로저를 받는 호출을 100번 중첩하면 끝나지 않았다.

한도 근처(블록 4,000겹, 연산자와 괄호 8,000개, 호출 사슬 4,000개)의 프로그램이 JIT, Debug, LLVM Release, WASM에서 같은 결과를 낸다. 예외는 `while`을 3,000겹 이상 중첩한 Release 빌드로, 스택은 넘지 않지만 LLVM의 루프 최적화가 1분 안에 끝나지 않았다(1,000겹은 8초). 클로저를 수백 겹 중첩한 코드도 컴파일 시간이 깊이의 세제곱에 가깝게 늘어난다. 둘 다 실제 코드에서 나오기 어려운 깊이라 이 핫픽스에서는 다루지 않았다.
