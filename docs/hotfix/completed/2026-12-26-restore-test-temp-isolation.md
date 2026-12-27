# Hotfix: 복원 테스트 임시 폴더 격리

상태: `complete` | 담당: `Claude` | 작성일: `2026-12-26`

## 문제

### 현재 동작

[`language_indexed_record_assignment_e2e.rs`](../../../crates/avocet-cli/tests/language_indexed_record_assignment_e2e.rs)의 두 테스트가 `cargo test`에서 가끔 하나씩 실패했다. `0.1.6-w5`의 병렬 회귀에서 처음 기록했다.

### 기대 동작

테스트마다 다른 임시 폴더를 쓰고, 병렬로 반복 실행해도 서로 간섭하지 않는다.

### 재현

수정 전 테스트 실행 파일을 여러 프로세스로 동시에 반복 실행한다. 부하가 없으면 6회 모두 통과했고, 6개 프로세스를 함께 돌리면 51회 중 5회 실패했다. 확인한 오류는 두 가지다.

- `bounds.avo`를 읽지 못함(`os error 2`): 다른 테스트가 폴더를 지웠다.
- 링커가 출력 폴더에 임시 폴더를 만들지 못함(`os error 3`): 다른 테스트가 끝나면서 폴더를 지웠다.

## 영향과 원인

- 영향: 테스트의 신뢰성만 해당한다. 컴파일러와 런타임의 동작에는 영향이 없다.
- 원인: `scratch()`가 폴더 이름에 프로세스 번호만 넣고, 시작할 때 그 폴더를 지웠다. `cargo test`는 한 파일의 테스트를 한 프로세스의 스레드로 실행하므로 두 테스트가 같은 폴더를 썼다.
- `cargo nextest`는 테스트마다 프로세스를 새로 만들어 이 결함이 드러나지 않는다.

## 범위

### 포함

- `scratch()`가 호출마다 새 폴더를 만들게 한다.
- 다른 테스트에 같은 문제가 있는지 조사한다.

### 제외

- [갓 만든 실행 파일을 실행하지 못하는 Windows 실패](../2026-12-26-windows-new-exe-failures.md)와 [Map 저장소 테스트의 병렬 간섭](2026-12-26-map-storage-test-interference.md).

## 관련 계약과 설계

- [테스트 전략](../../quality/testing-strategy.md). 언어 명세와 내부 설계는 바뀌지 않는다.

## 수정 계획

1. [x] 수정 전 코드로 실패를 재현하고 원인을 확인한다.
2. [x] 폴더 이름에 프로세스 번호와 호출 순번을 넣는다. [`numerics_shift_and_clamp_traps_e2e.rs`](../../../crates/avocet-cli/tests/numerics_shift_and_clamp_traps_e2e.rs)와 같은 방식이다.
3. [x] `crates/*/tests`에서 임시 폴더 이름을 만드는 코드와 그 호출을 조사한다.
4. [x] 수정 전후를 같은 부하에서 비교한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 수정 전 재현 | 수정 전 테스트 실행 파일을 6개 프로세스로 동시 반복 | 간섭 재현 | 51회 중 5회 실패 |
| 수정 후 부하 반복 | 수정 후 테스트 실행 파일을 6개 프로세스로 동시 반복 | 실패 0회 | 63회 중 0회 실패 |
| 요청한 명령 | `cargo test -p avocet-cli --test restore_revision_indexed_assignment_e2e` | 실패 0회 | 5회 연속 2/2 통과 |
| 포맷과 린트 | `cargo fmt --all --check`, `cargo clippy -p avocet-mir -p avocet-cli --all-targets` | 오류·경고 0건 | 통과 |
| 문서 검사 | `.venv/Scripts/python.exe tools/check-docs.py` | 문제 0건 | 통과 |

모든 실행은 `AVOCET_TEST_REQUIRE_LLVM=1`을 설정한 Windows x86-64에서 했다(포맷·린트·문서 검사 제외). Linux와 macOS에서는 실행하지 않았다.

## 위험과 복구

- 테스트가 실패하면 조사할 수 있도록 임시 폴더가 남는다. 이전과 같은 동작이다.

## 결과

`scratch()`가 프로세스 번호와 순번으로 호출마다 다른 폴더를 만들고, 각 테스트는 자기 폴더만 지운다.

다른 테스트에서는 두 테스트가 같은 임시 경로를 쓰는 경우를 찾지 못했다. 프로세스 번호만 쓰는 나머지 도우미는 테스트 하나에서만 부르거나 테스트마다 다른 이름을 받는다.

[`gpu_nvptx.rs`](../../../crates/avocet-codegen-mlir/src/gpu_nvptx.rs)의 `run_tool`도 프로세스 번호만 넣은 폴더와 고정된 파일 이름을 쓴다. 지금은 테스트 한 곳에서 한 번만 불러 충돌하지 않으므로 바꾸지 않았다. 한 프로세스에서 동시에 부르게 되면 이름에 순번을 넣어야 한다.
