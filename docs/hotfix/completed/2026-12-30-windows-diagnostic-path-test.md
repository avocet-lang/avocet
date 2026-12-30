# Hotfix: 수치 트랩 위치 테스트가 Windows에서 항상 실패함

상태: `completed` | 담당: `Claude` | 작성일: `2026-12-30` | 완료일: `2026-12-30`

## 문제

### 현재 동작

Windows에서 `numeric_locations_match_jit_for_operations_and_conversions`가 첫 사례(`divide`)에서 항상 실패한다. 나머지 다섯 사례는 실행되지 않는다.

### 기대 동작

여섯 사례가 모든 플랫폼에서 `avocet test`의 진단 위치와 실행 파일의 트랩 위치를 비교한다.

### 재현

Windows x86-64에서 다음을 실행한다.

```sh
cargo nextest run -p avocet-cli --test llvm_values_and_traps_e2e numeric_locations
```

진단은 `--> C:/Users/.../case.avo:1:37`인데 테스트는 `C:\Users\...\case.avo:`를 찾는다.

## 영향과 원인

- 영향: Windows의 전체 테스트가 항상 실패로 끝나고, 연산별 트랩 위치가 Windows에서 검증되지 않았다. 사용자 프로그램과 진단에는 영향이 없다.
- 원인: 진단은 모든 플랫폼에서 소스 경로를 `/`로 쓴다([`main.rs`](../../../crates/avocet-cli/src/main.rs)의 `load_source`). 테스트는 플랫폼 구분자를 그대로 쓰는 `path.display()`로 진단을 검색했다.
- 근거: `check`, `build`, `run`, `test`를 단일 파일과 작업 공간에 실행한 8가지 경우와 `check`의 AI-JSON이 모두 `/`로 출력했다.
- 구분: 테스트 결함이다. 진단의 경로 규칙은 레퍼런스에 적혀 있지 않았다.

## 범위

### 포함

- 테스트의 경로 비교와 [CLI 레퍼런스](../../reference/cli.md#진단-출력)의 경로 규칙.

### 제외

- 진단의 경로 형식. 이미 일관되며 바꾸지 않는다.

## 관련 계약과 설계

- 레퍼런스: [CLI 진단 출력](../../reference/cli.md#진단-출력).
- 관련 계획: [수치 트랩 메시지의 소스 위치](../2026-12-30-numeric-trap-source-location.md).

## 수정 계획

1. [x] 진단과 테스트 중 어느 쪽이 틀렸는지 확인한다.
2. [x] 테스트가 `/`로 바꾼 경로를 찾게 한다.
3. [x] 같은 실수를 한 테스트가 있는지 찾는다.
4. [x] 경로 규칙을 레퍼런스에 적는다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 재현 사례 | 위 명령 | 여섯 사례 통과 | 수정 전 실패, 수정 후 통과 |
| 관련 회귀 | `llvm_values_and_traps_e2e` 전체 | 모두 통과 | 28개 통과(Windows x86-64) |
| 같은 결함 | 테스트에서 `.display()`로 진단을 검색하는 곳 | 없음 | 이 테스트 하나뿐 |
| 포맷·문서 검사 | `cargo fmt --check`, `tools/check-docs.py` | 문제 0건 | 통과 |

## 위험과 복구

- 테스트와 문서만 바뀐다. `/`를 쓰는 플랫폼에서는 비교하는 문자열이 이전과 같다.

## 결과

[`llvm_values_and_traps_e2e.rs`](../../../crates/avocet-cli/tests/llvm_values_and_traps_e2e.rs)가 `/`로 통일한 경로를 찾는다. Windows에서도 여섯 연산의 위치가 진단과 같음을 확인했다. 다른 플랫폼에서는 실행하지 않았다.
