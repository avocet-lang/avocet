---
title: 작업 공간 빌드 캐시와 경고 재출력
id: DESIGN-TOOL-005
type: design
status: active
implementation: complete
since: v0.1.4
last-reviewed: 2026-12-31
related: [DESIGN-CG-001, DESIGN-FE-002, DESIGN-TOOL-001, ADR-0022]
---

# 작업 공간 빌드 캐시와 경고 재출력

## Overview

작업 공간의 `avocet build`와 `avocet run`은 입력이 바뀌지 않았으면 이전 출력 파일을 그대로 쓴다. 출력 옆의 표시 파일 `<출력>.avocet-cache`에 출력을 만든 입력의 지문, 출력 내용의 지문, 그 빌드가 보고한 경고를 저장한다. 캐시가 적중하면 프런트엔드를 실행하지 않고 저장한 경고를 처음 빌드와 같은 형식으로 다시 출력한다. 사용법은 [빌드 가이드](../../guides/avocet-build.md#작업-공간-빌드-캐시)에 있다.

## Goals and Non-goals

- 바뀐 것이 없는 빌드와 실행은 컴파일 없이 끝낸다.
- 적중한 빌드도 처음 빌드와 같은 진단을 보고한다. 경고는 캐시 적중 여부와 관계없이 빠지지 않는다.
- 단일 파일, WASM, `--emit-llvm-ir`는 대상이 아니다. 함수·모듈 단위 재사용은 이 캐시가 아니라 아래 객체 캐시가 맡는다.

## Invariants

1. 적중은 표시 파일의 형식 번호, 입력 지문, Python 스텁 검색 결과, 출력 파일 내용의 지문이 모두 같을 때만 일어난다. 하나라도 다르거나 표시 파일을 읽거나 해석할 수 없으면 적중하지 않는다.
2. 적중한 빌드가 보고하는 진단은 그 출력을 만든 빌드가 보고한 진단과 같다. 코드, 심각도, 범주, 메시지, 주·보조 위치(파일, 줄, 열, 코드 조각, 레이블), 문맥 기호, 패치를 그대로 저장하고 복원한다.
3. 오류가 있는 빌드는 출력을 만들지 않으므로 표시 파일도 쓰지 않는다. 저장되는 진단은 경고뿐이다.
4. 진단을 바꿀 수 있는 입력은 입력 지문(모든 패키지의 파일 내용)이나 스텁 검색 결과(`.pyi`)에 들어간다. 따라서 저장한 경고가 현재 소스와 다를 수 없다.

## Data Structures

표시 파일은 한 줄의 JSON이다.

| 필드 | 내용 |
| --- | --- |
| `format` | 표시 파일 형식 번호. 현재 5 |
| `fingerprint` | 입력 지문(16진 64비트) |
| `output` | 출력 파일 바이트의 지문 |
| `py_stubs` | 빌드가 검색한 Python 스텁의 배열. 아래 [Python 스텁](#python-스텁) 참고. `use py`가 없으면 비어 있다 |
| `diagnostics` | [AI-JSON v1.0](../../spec/ai-json-v1.0.schema.json)의 `Diagnostic` 배열. 처음 빌드가 보고한 경고 |

## Algorithms

입력 지문은 다음을 해시한다.

- 형식 문자열 `avocet-cli-build-cache-v11-native-builds`
- 해석된 모든 패키지의 이름, 버전, 내용 체크섬(패키지 폴더의 모든 파일. `Avocet.lock`과 빌드 산출물 폴더는 제외). Git 패키지는 해석할 때 스냅샷을 검증하며 계산한 체크섬(`ResolvedPackage.checksum`)을 쓴다. `--offline`과 `--frozen`의 해석은 경로 패키지의 체크섬을 비워 두므로 캐시가 디스크의 파일로 직접 계산한다. 이 값은 지문에만 쓰고 Lockfile에는 쓰지 않는다. 계산할 수 없으면 캐시를 쓰지 않는다.
- `[native]` 설정, FFI 옵션, `AVOCET_AR`·`AVOCET_CC`·`AVOCET_LINKER`·`AVOCET_LLVM_CLANG`·`AVOCET_RT_DIR`·`AVOCET_C_INCLUDE_PATH`, 헤더·라이브러리 검색 위치와 runtime 파일의 크기와 수정 시각. 호스트 실행 파일은 [선택한 정적 런타임](../codegen/cranelift.md)의 경로·프로필과 파일 상태도 포함한다.
- C 소스에서 만든 라이브러리마다 패키지, 이름, 결과 키와 파일의 해시. [네이티브 빌드](native-build.md#작업-공간-빌드)는 이 캐시보다 먼저 끝난다.
- 작업 공간 루트 경로. 저장한 경고는 소스를 절대 경로로 가리키므로 옮기거나 복사한 작업 공간은 적중하지 않는다.
- 헤더 검색 위치를 정하는 `use c` 선언은 소스의 토큰에서 찾는다(`avocet_parser::foreign_imports`). 문자열과 주석의 글자는 선언이 아니다.
- 진입 패키지, 출력 경로, 타깃, 프로필, 산출물 종류(`Executable`·`StaticLibrary`·`ObjectFile`), GPU 옵션
- 실행 중인 `avocet` 실행 파일의 크기와 수정 시각

### Python 스텁

컴파일러가 읽는 Python 입력은 `.pyi` 스텁뿐이다. 인터프리터는 스텁을 찾을 `sys.path`를 얻는 데만 쓰고, libpython은 만들어진 프로그램이 실행할 때 찾는다. 어떤 스텁을 읽을지는 프런트엔드를 실행해야 알 수 있으므로(재내보내기는 다른 스텁으로 이어진다) 입력 지문에 넣지 않고 빌드한 뒤 표시 파일에 기록한다.

- [`PyStubSet`](../../../crates/avocet-ffi/src/pystub.rs)은 모듈을 처음 찾을 때마다 검색 하나(`PyStubSearch`)를 남긴다. 검색한 소스 쪽 디렉터리, 모듈 이름, 찾은 파일의 절대 경로와 읽은 내용의 해시다. 찾지 못한 검색도 남긴다.
- HIR 결과(`HirResult::py_stubs`)가 모듈의 검색을 전달하고, CLI가 작업 공간의 검색을 모아 `py_stubs`에 쓴다.
- 캐시를 확인할 때 같은 검색을 같은 코드로 다시 실행한다. 모든 검색이 같은 경로와 같은 내용을 찾으면 적중한다. 스텁의 수정과 삭제, 더 앞선 위치에 생긴 스텁, `AVOCET_PY_STUB_PATH`와 `AVOCET_PYTHON`, 설치된 패키지의 변경은 찾는 파일이 달라질 때 빗나간다. 찾는 파일이 같으면 환경이 달라도 컴파일 결과가 같으므로 적중한다.
- 빌드에 들어가지 않는 파일(`tests/`, `examples/`, import하지 않은 모듈)의 `use py`는 검색을 남기지 않으므로 영향이 없다.

적중하면 Lockfile을 갱신하고, `[native]` 계획을 설정한 뒤, 실행 파일 빌드(`Executable`)인 경우 runtime 파일을 복사하고 저장한 경고를 출력한다. 빗나가면 프런트엔드부터 다시 빌드하고, 출력이 만들어지면 표시 파일을 새로 쓴다.

## Interfaces and Contracts

경고를 출력하는 위치와 형식은 캐시 적중 여부와 관계없이 같다. 규칙은 [ADR-0022](../../adr/0022-build-and-run-diagnostic-reports.md)와 [CLI 레퍼런스](../../reference/cli.md#진단-출력)에 있다.

### 진단 무효화와 코드 생성 무효화

두 무효화는 키가 다르다.

| 대상 | 키 | API 상태(`@deprecated`, `@experimental`)만 바꾼 경우 |
| --- | --- | --- |
| 진단(이 캐시) | 패키지 내용 체크섬을 포함한 입력 지문 | 빗나간다. 프런트엔드가 새 경고를 만든다 |
| Release LLVM 객체 | 모듈 LLVM IR과 도구 식별자(`target/release/llvm-objects`) | IR이 같으므로 모듈 객체를 재사용한다(`llvm-cache=k/m`) |
| Cranelift 함수 | 함수의 CLIF와 대상 ISA·플래그(`target/<프로필>/cranelift-objects`, [DESIGN-CG-007](../codegen/object-cache.md)) | CLIF가 같으므로 함수 기계어를 재사용한다(`cranelift-cache=k/m`) |

API 상태는 MIR, CLIF, LLVM IR에 들어가지 않는다([DESIGN-FE-002](../frontend/language-attributes.md)). 그래서 상태만 바꾼 빌드는 Debug와 Release 모두 경고를 새로 만들고 코드 생성 결과는 재사용한다.

## Error Handling and Edge Cases

- 표시 파일을 쓰지 못해도 빌드는 성공한다. 다음 빌드가 빗나갈 뿐이다.
- 출력 파일을 지우거나 고치면 출력 지문이 달라져 빗나간다.
- 체크섬은 파일의 바이트를 그대로 해시하므로 CRLF와 LF만 달라도 빗나간다.

## Performance Considerations

적중 여부를 판단하려면 모든 패키지의 소스를 읽어 체크섬을 계산하고 출력 파일을 한 번 해시한다. 외부 import를 찾으려고 소스마다 토큰을 만든다. 구문 분석을 포함한 프런트엔드와 코드 생성은 실행하지 않는다. 표시 파일을 쓸 때도 출력 파일을 한 번 해시한다.

기록된 스텁이 소스 디렉터리, `-I`, `AVOCET_PY_STUB_PATH`에 모두 있으면 인터프리터를 실행하지 않는다. 그 밖의 스텁이나 찾지 못한 모듈이 있으면 `sys.path`를 얻으려고 인터프리터를 한 번 실행한다(Windows x86-64에서 약 70ms, 앞선 후보 `python3`가 실패하면 약 180ms). `sys.path`를 저장해 두면 패키지 설치나 환경 변경을 놓치므로 저장하지 않는다.

## Testing and Verification

| 검증 | 테스트 |
| --- | --- |
| 적중한 `build`·`run`이 사람용·AI-JSON 형식 모두에서 처음 빌드와 같은 경고를 출력하고 프런트엔드를 실행하지 않음 | `build_cache_hits_replay_warnings_for_*` ([`cli_attributes_e2e.rs`](../../../crates/avocet-cli/tests/cli_attributes_e2e.rs)) |
| 상태만 바꾸면 빗나가고 새 경고를 보고하며, 다음 적중은 새 경고를 다시 출력 | 같은 테스트 |
| 상태만 바꾼 Release 빌드의 LLVM 객체 재사용 | `release_object_cache_reuses_objects_after_status_edit`, `release_object_cache_recompiles_module_when_inline_changes` ([`cli_attributes_e2e.rs`](../../../crates/avocet-cli/tests/cli_attributes_e2e.rs)) |
| 라이브러리 패키지 Debug·Release 정적 아카이브 빌드 캐시 적중·경고 재출력·부분 객체 캐시 재사용 | `single_library_package_debug_build_archives_all_modules_and_updates_cache`, `single_library_package_release_build_uses_llvm_and_caches_objects` ([`packages_library_build_e2e.rs`](../../../crates/avocet-cli/tests/packages_library_build_e2e.rs)) |
| `--offline` 빌드·실행이 진입 패키지와 경로 의존 패키지의 소스 수정에 빗나가고, Git 스냅샷의 수정은 `SOURCE_INTEGRITY`로 거부하며, 수정이 없으면 적중하고, Lockfile을 바꾸지 않음 | `offline_builds_reuse_the_cache_until_a_package_source_changes` ([`packages_docs_registry_and_build_cache_e2e.rs`](../../../crates/avocet-cli/tests/packages_docs_registry_and_build_cache_e2e.rs)) |
| `use py`가 있는 작업 공간의 적중. 스텁과 재내보내기한 스텁의 수정, 더 앞선 스텁의 추가와 삭제, `AVOCET_PY_STUB_PATH`와 `AVOCET_PYTHON` 변경에 빗나가고 새 진단을 보고함. 빌드에 없는 파일의 `use py`는 영향이 없음 | `python_builds_are_reused_until_a_stub_search_changes`, `python_stubs_of_the_host_interpreter_are_checked`, `python_imports_outside_the_build_do_not_matter` (같은 파일) |
| C 소스나 헤더만 바꿔도 빗나가고, 바뀐 것이 없으면 적중 | `the_workspace_build_follows_c_changes` ([`native_build_e2e.rs`](../../../crates/avocet-cli/tests/native_build_e2e.rs)) |

## Implementation Status

[`main.rs`](../../../crates/avocet-cli/src/main.rs)의 `workspace_build_cache`, `build_cache_hit`, `write_build_cache`에 구현되어 있다.

## Known Limitations

- 호환성 정책: 표시 파일은 로컬 빌드 산출물이며 공개 형식이 아니다. 필드나 의미가 바뀌면 형식 번호와 형식 문자열을 함께 올린다. 다른 형식의 표시 파일은 빗나가고 다음 빌드가 덮어쓴다. 입력 지문에 `avocet` 실행 파일이 들어가므로 다른 버전의 CLI는 서로의 캐시를 쓰지 않는다.

## Related Documents

[네이티브 빌드](native-build.md#작업-공간-빌드) · [Cranelift 백엔드](../codegen/cranelift.md) · [Language Attribute](../frontend/language-attributes.md) · [빌드 가이드](../../guides/avocet-build.md#작업-공간-빌드-캐시)
