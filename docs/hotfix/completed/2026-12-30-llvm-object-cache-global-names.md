# Hotfix: 다른 모듈의 수정이나 `--verbose` 때문에 LLVM 오브젝트 캐시가 빗나감

상태: `completed` | 담당: `Claude` | 작성일: `2026-12-30` | 완료일: `2026-12-30`

## 문제

### 현재 동작

작업 공간의 Release 빌드에서 소스가 그대로인 모듈도 LLVM 오브젝트를 재사용하지 못한다. 앞 순서의 모듈을 고치거나 `--verbose`를 켜거나 끄면 뒤의 모듈이 거의 모두 빗나간다.

### 기대 동작

모듈의 LLVM IR은 그 모듈의 입력으로만 정해진다. 한 모듈의 함수 본문만 바꾸면 그 모듈만 다시 컴파일하고, `--verbose`는 캐시에 영향을 주지 않는다.

### 재현

모듈이 55개인 `avo`의 복사본에서 `avocet build --release`를 실행했다(Windows x86-64).

| 직전 빌드와의 차이 | `llvm-cache` |
| --- | --- |
| 없음(`avo.exe.avocet-cache`만 삭제) | `55/55` |
| 마지막 모듈 `main`에 레코드를 만드는 함수 추가 | `54/55` |
| 첫 모듈 `base.source`에 레코드를 만들지 않는 함수 추가 | `54/55` |
| 첫 모듈 `base.source`에 레코드를 만드는 함수 추가 | `2/55` |
| `--verbose`를 켜거나 끔 | `2/55` |

모듈이 두 개이고 레코드를 만들지 않는 작업 공간에서는 `--verbose`를 바꿔도 `2/2`였다.

## 영향과 원인

- 여러 모듈로 된 작업 공간의 Release 증분 빌드가 영향을 받는다. `avo`에서 `clang` 단계는 모두 적중하면 0.05초, 모두 빗나가면 1.4초다. 실행 결과는 바뀌지 않는다.
- [`llvm_lower.rs`](../../../crates/avocet-codegen-mlir/src/llvm_lower.rs)는 `%record_field_<n>` 같은 임시 이름의 번호를 프로세스 전역 카운터 `LLVM_TMP_SEQ`에서 얻는다. 모듈을 차례로 출력하므로 앞 모듈이 번호를 더 쓰면 뒤 모듈의 이름이 모두 밀린다. 캐시 키는 IR 전문의 해시여서 이름만 달라도 빗나간다.
- `--verbose`는 요약을 위해 MLIR 분석을 먼저 실행하고, 이 분석도 같은 카운터를 쓴다. `--emit-llvm-ir`로 비교하면 첫 차이는 `%record_field_1`과 `%record_field_158`이다.
- 구현 결함이다.

## 범위

### 포함

- LLVM IR 임시 이름의 번호를 모듈이나 함수 안에서 정하기.
- `LLVM_TMP_SEQ`를 쓰는 모든 위치. IR 이름이 아니라 임시 파일 이름처럼 프로세스 안에서 고유해야 하는 용도는 구분한다.

### 제외

- 프런트엔드, 네이티브 검사, 함수 선별, 링크의 증분 처리.

## 관련 계약과 설계

- [LLVM Release 설계](../../design/codegen/llvm.md), [오브젝트 캐시 설계](../../design/codegen/object-cache.md), [빌드 가이드](../../guides/avocet-build.md#llvm-오브젝트-캐시).
- 기존 회귀는 [`cli_attributes_e2e.rs`](../../../crates/avocet-cli/tests/cli_attributes_e2e.rs)의 `release_object_cache_*`에 있다.

## 수정 계획

1. [x] 빗나가는 조건과 달라지는 IR을 확인한다.
2. [x] `LLVM_TMP_SEQ`의 사용처를 IR 이름과 그 밖의 용도로 나누고, IR 이름은 출력기마다 0부터 시작하는 카운터로 바꾼다. 한 함수 안에서 이름이 겹치지 않아야 한다.
3. [x] 앞 모듈에 레코드를 추가한 경우와 `--verbose`를 바꾼 경우의 회귀 테스트를 추가한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 모듈 독립성 | 레코드를 만드는 모듈 두 개 이상의 작업 공간에서 첫 모듈 수정 | 고친 모듈만 빗나감 | 통과(`1/2`) |
| `--verbose` | 같은 작업 공간에서 켜고 끄며 빌드 | 모두 적중 | 통과(`2/2`). 수정 전 `0/2` |
| 실제 작업 공간 | `avo`의 위 재현 | 첫 모듈 수정이 `54/55` | `54/55`. `--verbose`를 켜고 꺼도 `55/55` |
| 관련 회귀 | `avocet-codegen-mlir`, `llvm_*`, `cli_attributes_e2e` | 모두 통과 | Windows x86-64 전체 회귀 1,963개 중 1,962개 통과. 실패한 `numeric_locations_match_jit_for_operations_and_conversions`는 수정 전부터 실패하며, 테스트가 `\` 경로를 찾지만 진단은 `/`로 출력한다. [별도 hotfix](2026-12-30-windows-diagnostic-path-test.md)에서 고쳤다 |

## 위험과 복구

- 번호의 범위를 잘못 정하면 한 함수에 같은 이름이 두 번 나와 `clang`이 IR을 거부한다. 인라인한 본문과 중첩 영역을 테스트에 넣는다.
- 문제가 생기면 카운터 변경을 되돌린다. 캐시만 다시 빗나간다.

## 결과

- 레코드 필드와 스택 필드의 주소 이름은 모듈 출력기의 카운터(`fresh`)에서 얻는다. `i128`을 두 워드로 나누는 `emit_abi_pack_i128`의 중간 이름은 함수 안에서 고유한 결과 이름에서 만든다. 전역 카운터는 임시 파일 이름에만 쓰고 `TEMP_FILE_SEQ`로 이름을 바꿨다.
- 하강 기준선 하네스([`baseline.rs`](../../../crates/avocet-codegen-mlir/src/lower/baseline.rs))가 전역 번호를 다시 매기던 단계는 필요 없어 지웠다. 이전 커밋에서 기록한 기준선의 LLVM IR과는 이름이 다르다.
- 캐시 키의 구성은 바뀌지 않아 신원 문자열을 올리지 않았다. 신원에 `avocet` 실행 파일이 들어가므로 이전 오브젝트와 섞이지 않는다.
- 회귀 테스트는 `release_object_cache_is_independent_of_other_modules_and_verbose`([`cli_attributes_e2e.rs`](../../../crates/avocet-cli/tests/cli_attributes_e2e.rs))다. 수정 전 코드에서는 실패한다. Windows x86-64에서 확인했다.
