# Hotfix: `use py`가 하나라도 있으면 작업 공간 빌드 캐시를 쓰지 못함

상태: `completed` | 담당: `Claude` | 작성일: `2026-12-30` | 완료일: `2026-12-30`

## 문제

### 현재 동작

패키지 폴더의 `.avo` 파일 하나라도 `use py`를 선언하면 바뀐 것이 없어도 작업 공간 전체를 다시 빌드한다. 의존 패키지의 파일과, 빌드에 들어가지 않는 `tests/`나 `examples/`의 파일도 해당한다.

### 기대 동작

빌드 결과에 영향을 주는 Python 입력이 그대로이면 `Reused cached`로 끝난다. 그 입력이 바뀌면 다시 빌드한다.

### 재현

`use py "math" as math`가 있는 패키지를 두 번 빌드하면 두 번 모두 `Built [debug]`를 출력한다.

## 영향과 원인

- Python을 쓰는 작업 공간의 `build`와 `run`이 영향을 받는다. 모듈별 LLVM 오브젝트와 함수별 Cranelift 캐시는 계속 동작하지만 프런트엔드와 링크는 매번 실행한다. 약 5만 8천 줄인 `avo`는 이 단계들에 약 5초가 걸린다.
- [`main.rs`](../../../crates/avocet-cli/src/main.rs)의 `package_c_import_dirs`는 `use py`를 찾으면 캐시를 끈다. 입력 지문이 Python 스텁과 인터프리터를 추적하지 않기 때문이다. [설계](../../design/tooling/workspace-build-cache.md)에 적힌 제한이며 잘못된 결과를 내지는 않는다.
- 컴파일할 때 읽는 Python 입력은 [`pystub.rs`](../../../crates/avocet-ffi/src/pystub.rs)가 찾는 `.pyi` 파일이다. 검색 위치는 소스 폴더, `AVOCET_PY_STUB_PATH`, 호스트 인터프리터의 `sys.path`이고, 인터프리터는 `AVOCET_PYTHON`, `python3`, `python` 순서로 찾는다. libpython은 [런타임](../../../runtime/avocet-rt/src/python.rs)이 실행할 때 찾는다.

## 범위

### 포함

- 빌드가 읽은 스텁과 스텁의 검색 결과를 캐시의 입력으로 추적하기.
- 빌드에 들어가지 않는 파일의 `use py`를 판정에서 뺄지 결정하기.

### 제외

- 단일 파일 빌드, WASM, `--emit-llvm-ir`의 캐시.
- 모듈 단위의 증분 프런트엔드.

## 관련 계약과 설계

- [작업 공간 빌드 캐시 설계](../../design/tooling/workspace-build-cache.md)를 구현 전에 고친다. 표시 파일의 필드가 바뀌면 형식 번호와 형식 문자열을 올린다.
- [빌드 가이드](../../guides/avocet-build.md#작업-공간-빌드-캐시)의 제외 목록.
- 선행 작업은 [`use py` 글자 판정 hotfix](2026-12-30-build-cache-python-text.md)다.

## 수정 계획

1. [x] 컴파일할 때와 실행할 때 읽는 Python 입력을 구분한다.
2. [x] 추적할 값을 설계 문서에 정한다. 후보는 읽은 `.pyi`의 경로와 내용 해시, 찾았지만 없었던 위치, `AVOCET_PYTHON`과 `AVOCET_PY_STUB_PATH`, 선택한 인터프리터와 `sys.path`다.
3. [x] 캐시를 확인할 때 인터프리터를 실행하는 비용을 재고, 결과를 저장해 둘지 정한다.
4. [x] 구현하고 아래 무효화 조건을 회귀 테스트에 추가한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 적중 | `use py`가 있는 패키지를 두 번 빌드 | 두 번째가 `Reused cached` | 통과 |
| 무효화 | 읽은 스텁과 재내보내기한 스텁의 수정, 더 앞선 위치에 새 스텁 추가, 스텁 삭제, 환경 변수와 인터프리터 변경 | 찾는 스텁이 달라지면 다시 빌드하고 새 진단을 보고 | 통과. 비교를 빼면 실패 |
| 인터프리터 없음 | Python이 없는 환경 | 지금과 같은 진단을 내고 오래된 결과를 쓰지 않음 | 재사용하지 않음을 확인. `PATH`에 링커도 없으므로 진단은 비교하지 않음 |
| 관련 회귀 | `packages_*`, `ffi_*` | 모두 통과 | Windows x86-64 전체 회귀 1,963개 중 1,962개 통과. 실패한 `numeric_locations_match_jit_for_operations_and_conversions`는 수정 전부터 실패하며, 테스트가 `\` 경로를 찾지만 진단은 `/`로 출력한다. [별도 hotfix](2026-12-30-windows-diagnostic-path-test.md)에서 고쳤다 |

## 위험과 복구

- 입력을 하나라도 놓치면 오래된 실행 파일을 재사용한다. 입력을 모두 알 수 없으면 캐시를 쓰지 않는다.
- 문제가 생기면 `use py`가 있을 때 캐시를 끄는 현재 동작으로 되돌린다.

## 결과

- 후보 입력을 하나씩 추적하지 않고 스텁 검색의 결과를 기록한다. 빌드가 검색한 모듈마다 찾은 파일의 경로와 내용 해시, 또는 찾지 못했다는 사실을 표시 파일에 남기고, 캐시를 확인할 때 같은 코드로 다시 검색해 비교한다. 환경 변수나 인터프리터가 바뀌어도 찾는 파일이 같으면 컴파일 결과가 같으므로 재사용한다. 규칙은 [설계](../../design/tooling/workspace-build-cache.md#python-스텁)에 있다.
- 빌드가 컴파일하지 않는 파일의 `use py`는 검색을 남기지 않으므로 판정에서 빠진다.
- 인터프리터는 소스 디렉터리, `-I`, `AVOCET_PY_STUB_PATH`에서 스텁을 찾지 못한 모듈이 있을 때만 실행한다. 이 환경에서 `python`은 약 70ms, 실패하는 `python3`를 먼저 시도하면 약 180ms였다. `sys.path`를 저장하면 환경 변경을 놓치므로 저장하지 않는다.
- 표시 파일 형식을 5로, 형식 문자열을 `v10`으로 올렸다.
- 테스트는 `python_builds_are_reused_until_a_stub_search_changes`, `python_stubs_of_the_host_interpreter_are_checked`, `python_imports_outside_the_build_do_not_matter`([`packages_docs_registry_and_build_cache_e2e.rs`](../../../crates/avocet-cli/tests/packages_docs_registry_and_build_cache_e2e.rs))다. 이전 테스트 `only_a_python_import_turns_the_build_cache_off`를 대신한다. Windows x86-64에서 확인했다.
- 패키지 체크섬은 패키지 폴더의 모든 파일을 해시하므로, 패키지 안의 파일은 빌드에 쓰이지 않아도 고치면 다시 빌드한다. 이번에 바꾸지 않았고 설계 문서의 설명만 바로잡았다.
