---
title: 증분 검사에서 네이티브 선택 요약을 재사용한다
id: DESIGN-TOOL-003
type: design
status: active
implementation: complete
since: v0.1.3
last-reviewed: 2027-01-02
related: [RFC-0015, ADR-0015, ARCH-AI-001]
---

# 증분 검사에서 네이티브 선택 요약을 재사용한다

## Overview

MCP와 LSP가 공유하는 가상 파일 Salsa 데이터베이스에서 Cranelift 네이티브 선택의 모듈별 준비 결과와 export 요약을 재사용한다. 모듈 import 그래프는 dependency-first DAG다. CLI의 전체 프로젝트 검사는 기존 Cranelift 경로를 사용한다.

## Goals and Non-goals

- 본문만 바뀐 모듈의 준비 MIR과 네이티브 export 요약을 재사용한다.
- 의존성 export가 바뀌면 역의존 importer를 재평가한다.
- 현재 소스 위치의 진단과 전체 선택 결과의 의미를 보존한다.
- 이 설계는 프로세스 사이 캐시를 추가하지 않는다.

## Requirements

- 증분 검사의 진단과 패치는 같은 소스를 처음부터 계산한 결과와 같다.
- MCP와 LSP는 파일마다 진단을 보고한다. 검사한 파일과 그 의존 모듈의 보고를 합치면 CLI 프로젝트 `check`의 결과와 같다.
- MIR은 CLI의 프로젝트 빌드와 같은 규칙으로 하강한다. 다른 모듈의 제네릭 인스턴스, 매개변수 소유권 모드, `std.par` 커널 본문을 모두 반영한다.
- MCP와 LSP는 각 서버의 Salsa DB 안에서만 결과를 재사용한다. import 순환은 오류로 거부한다.

## Invariants

- import closure는 dependency-first 순서이고, 검사한 파일이 마지막이다.
- 모듈은 resolver가 정한 canonical module name으로, 선언은 이름으로 구별한다. `FuncId`, MIR 배열 인덱스, 파일 경로, span을 식별자로 쓰지 않는다.
- importer는 다른 모듈의 MIR을 직접 읽지 않고 `NativeInterface`와 `NativeExport`만 읽는다. 두 값에는 본문과 span이 없으므로, 비교에서 빠뜨린 필드 때문에 오래된 결과를 쓰는 일이 생기지 않는다.
- 제네릭 본문이 있는 프로그램은 모듈별로 선택하지 않는다. 제네릭 본문은 importer가 제공한 구현을 호출할 수 있어 어떤 모듈 순서도 모든 호출 대상을 앞에 두지 못한다. 이때는 closure 전체의 준비된 MIR을 입력으로 읽고 고정점까지 선택한다.
- 진단은 하류로 전달하는 요약에 넣지 않고 현재 MIR과 현재 `SourceFile`로 만든다.
- 제네릭 인스턴스는 모든 매개변수를 빌린다. 그래서 모듈이 내보내는 소유권 모드는 인스턴스 집합과 무관하다.

## Data Structures

`VirtualFile`과 `VirtualDeps`는 Salsa 입력이고, `VirtualImport`는 가져온 파일과 그 파일의 `VirtualDeps`를 함께 가진다.

| 질의 | 결과 | 하류 재계산을 멈추는 조건 |
| --- | --- | --- |
| `dependency_closure`, `module_closure` | dependency-first 의존 모듈·전체 모듈 목록 | import가 같다 |
| `import_registry_cached` | `Arc<ModuleExport>`를 공유하는 span-free `ModuleRegistry` | 의존 `VirtualDeps`·상위 export가 같다 |
| `dependency_param_modes` | 의존 모듈의 합쳐진 매개변수 소유권(`ImportedModes`) | 의존 모듈의 소유권이 같다 |
| `dependency_has_generics` | 의존 모듈의 제네릭 함수·메서드 존재 여부 | 제네릭 유무가 같다 |
| `lower_module` | 한 모듈의 MIR, MIR 진단, 다른 모듈에 요청한 인스턴스 | MIR이 같다 |
| `param_modes` | 공개 함수·메서드의 매개변수 소유권 | 소유권이 같다 |
| `export_kernels` | `std.par` 커널이 펼칠 함수 본문 | 본문이 같다 |
| `instance_requests` | 모듈이 요청한 제네릭 인스턴스 | 요청이 같다 |
| `program_instances` | 한 프로그램에 필요한 인스턴스 전체 | 목록이 같다 |
| `prepare_native_module` | `prepare_native_mir`을 거친 MIR | MIR이 같다 |
| `native_interface` | 타입 정의와 함수·메서드 시그니처(`NativeInterface`) | 인터페이스가 같다 |
| `dependency_native_context` | 의존 모듈의 사전 인덱싱된 `NativeDependencies`(함수·타입·메서드·export) | 의존 인터페이스·export가 같다 |
| `select_native_module` | 네이티브 export와 지원하지 않는 본문의 진단 | 같다 |
| `native_exports` | 네이티브 export | export가 같다 |
| `check_front_end`, `check_virtual_file` | 파일의 진단 | 진단이 같다 |

`import_registry_cached`, `dependency_closure`, `dependency_param_modes`, `dependency_has_generics`, `dependency_native_context`는 모두 `VirtualDeps`만 입력으로 받아 편집 중인 파일 본문과 독립적이다. 따라서 본문만 바뀐 편집에서는 상위 의존성 테이블을 다시 병합·복사하지 않고 그대로 재사용하며, `lower_module`도 제네릭 인스턴스 요청이 없으면 편집 대상 파일의 `export_module`을 호출하지 않는다.

`ProgramInstances`는 인스턴스 목록과 그 목록을 요청한 루트를 담는 interned 값이다. `lower_module`은 자기 모듈의 인스턴스만 키로 받는다. 대부분의 모듈은 인스턴스가 없어 어느 파일에서 검사를 시작해도 같은 결과를 쓴다. `std.par`를 쓰는 모듈만 의존 모듈의 인스턴스까지 받는다. MIR을 담는 두 질의는 모듈 4,096개분까지만 보관해(`lru`), 긴 세션에서 타입 조합이 바뀔 때마다 결과가 쌓이는 것을 제한한다.

## Algorithms

1. `program_instances`가 closure의 모듈을 하강하고 요청을 모은다. 새 요청이 없을 때까지 요청받은 모듈만 다시 하강한다. 순서와 한도(`MAX_GENERIC_ROUNDS`)는 CLI와 같다.
2. `check_front_end`가 파일의 구문·HIR·MIR 진단을 모은다. 인스턴스가 있는 의존 모듈의 MIR 진단도 읽고, 그 모듈을 따로 검사해도 나오는 진단은 뺀다. 남는 것은 이 파일이 넘긴 타입 때문에 생긴 진단이다.
3. 오류가 있거나 closure에 컴파일되지 않는 모듈이 있으면 여기서 끝난다. 경고는 다음 단계를 막지 않는다.
4. closure에 제네릭 본문이 없으면 `select_native_module`이 의존 모듈의 인터페이스와 export로 파일 하나를 선택한다. 본문이나 위치만 바뀐 의존 모듈은 두 값이 같아 전파가 멈춘다.
5. 제네릭 본문이 있으면 `native_prepared_diagnostics`로 closure 전체를 선택하고, 의존 모듈의 진단은 2번과 같은 방법으로 걸러 낸다.

MCP와 LSP는 모두 Tarjan의 강한 연결 요소(SCC)로 가져온 파일의 `VirtualDeps`를 먼저 준비하고, 비순환 가져오기에만 의존성 입력을 채워 한 번에 저장한다. 패키지 안(`prepare_package_deps_all`)과 패키지 밖 모두 같은 규칙을 따른다. 서로를 가져오는 강한 연결 요소 안의 가져오기와 자기 자신을 가져오는 선언은 `VirtualDeps.imports`에 넣지 않고 `VirtualDeps.errors`에 순환 가져오기 오류(`E4002`)로 기록한다. 따라서 입력 그래프는 항상 비순환 DAG로 유지되고, 어느 파일에서 시작해도 저장하는 형태가 같으며, 본문만 바뀐 편집 한 번은 편집한 파일의 텍스트 입력 하나만 바꾼다.

MCP는 파일의 `use` 목록이 실제로 바뀌거나 파일이 추가·제거될 때만 import 그래프 세대를 올려 의존성 캐시를 갱신한다. 본문만 바뀐 편집에서는 캐시를 재사용한다. LSP는 한 번의 준비에서 디렉터리마다 매니페스트를 한 번 찾고, 패키지 준비 결과의 모든 모듈을 같은 준비 패스에서 재사용한다.

## Interfaces and Contracts

- `native_module_selection`과 `native_module_selection_with_deps`는 의존 모듈의 `NativeInterface`·export(또는 사전 인덱싱된 `NativeDependencies`)와 선택할 모듈의 준비된 MIR을 받는다. 제네릭 본문이 있는 입력에는 쓰지 않는다.
- `native_prepared_diagnostics`는 준비된 MIR 전체를 받아 모듈별 진단을 돌려준다.
- `native_codegen_selection`은 CLI가 쓰는 전체 계산이다. 작업 공간 빌드가 export를 LLVM 함수 선택과 Cranelift 모듈 병렬 컴파일에 재사용한다. 고정점 반복은 호출하는 이름들의 입력이 바뀐 모듈만 다시 선택한다.
- `avocet_mir::export_param_modes`와 `MAX_GENERIC_ROUNDS`는 CLI와 이 DB가 함께 쓴다.
- `run_file_tests`는 검사한 것과 같은 MIR로 파일의 테스트를 실행한다. MCP의 `avocet_run_tests`·`avocet_apply_patch`와 LSP의 `avocet.runTest`가 쓴다.

다른 모듈에서 생긴 진단은 원래 위치를 유지한다. LSP는 문서마다 그 문서 안의 위치만 표시할 수 있으므로, 그 모듈로 이어지는 `use`에 진단을 표시하고 원래 위치를 관련 정보로 붙인다. MCP의 `avocet_apply_patch`는 패치가 가리키는 파일을 고치고, 요청한 파일이 아닌 파일의 새 내용은 `other_files`로 돌려준다.

## Error Handling and Edge Cases

순환 import(두 파일, 세 파일 이상, 자기 자신, 패키지 안과 밖 모두)는 의존성 준비 단계에서 `VirtualDeps.imports` 대신 `VirtualDeps.errors`에 기록해 Salsa 질의 순환을 막고 HIR에서 `use` 경로 위치의 `E4002`로 보고한다. 의존 모듈이 컴파일되지 않으면 그 모듈을 쓰는 파일은 네이티브 선택을 건너뛴다. CLI는 어느 모듈에든 오류가 있으면 프로젝트 전체의 선택을 건너뛰지만, 서버는 그 오류와 무관한 모듈을 계속 검사한다.

## Performance Considerations

짧은 단일 파일 검사는 실행 시간이 아니라 실행한 Salsa 질의로 검증한다. 바뀐 버퍼 하나의 검사는 `parse_virtual_file`·`analyze_virtual_file`·`check_virtual_file`을 한 번씩 실행하고, 같은 버퍼를 다시 검사하면 질의를 실행하지 않는다. 벽시계 10ms gate는 병렬 테스트에서 스레드가 선점된 시간까지 재므로 평소 1–2ms인 검사가 20–46ms로 실패했다. 10k 증분 검사 Release 10ms·Debug 100ms gate는 여러 편집의 중앙값으로 유지한다. 영속 캐시는 별도 RFC/ADR로 결정한다.

제네릭 본문이 있는 프로그램은 편집마다 closure 전체를 다시 선택한다. 준비된 MIR은 재사용하므로 비용은 선택 한두 번이다.

## Testing and Verification

- [`db/tests.rs`](../../../crates/avocet-mcp/src/db/tests.rs)는 여러 번 편집한 DB를 새 DB, 그리고 DB 없이 CLI와 같은 순서로 계산한 결과와 비교한다. 다이아몬드 의존성을 포함한 다섯 모듈에서 본문·위치·시그니처·타입·소유권·네이티브 지원 여부를 바꾸고, export와 모듈을 추가·삭제한다. 모든 버전을 한 번씩 적용하고 되돌리는 테스트와, 시드 4개로 150번씩 편집하는 테스트가 있다. 25모듈 연쇄에서 편집마다 다시 실행한 질의 수도 검사한다.
- [`cli_mcp_lsp_check_parity_e2e.rs`](../../../crates/avocet-cli/tests/cli_mcp_lsp_check_parity_e2e.rs)는 같은 프로젝트에서 `avocet check`, MCP, LSP의 진단을 비교한다.
- [`mcp_sibling_modules_tests.rs`](../../../crates/avocet-mcp/tests/mcp_sibling_modules_tests.rs)는 import 변경과 순환이 섞인 편집을 새 서버와 비교하고, 다른 모듈의 제네릭 함수와 소유 매개변수를 쓰는 테스트를 실행한다.
- [`mcp_self_healing_tests.rs`](../../../crates/avocet-mcp/tests/mcp_self_healing_tests.rs)는 짧은 단일 파일 검사가 앞 단계 질의를 한 번씩만 실행하고, 같은 버퍼를 다시 검사하면 캐시만 쓰는지 검사한다.
- [`avocet-lsp`의 `server.rs`](../../../crates/avocet-lsp/src/server.rs)와 [`avocet-mcp`의 `server.rs`](../../../crates/avocet-mcp/src/server.rs)의 단위 테스트는 편집 한 번에 바뀌는 입력이 하나인지와 순환 가져오기의 진단과 안정된 저장 형태를 검사한다.
- [`mcp_symbol_and_slice_tests.rs`](../../../crates/avocet-mcp/tests/mcp_symbol_and_slice_tests.rs)는 10k fixture에서 증분 `avocet_check`의 지연 gate를 잰다.
- [`language_generic_inference_e2e.rs`](../../../crates/avocet-cli/tests/language_generic_inference_e2e.rs)는 라이브러리의 제네릭 trait bound가 앱의 구현을 호출하는 경우를 `check`, JIT, Debug, Release에서 검사한다.
- `python tools/run-local-tests.py asan`은 `avocet-mcp`의 증분 검사 테스트를 AddressSanitizer와 LeakSanitizer로 실행한다.

## Implementation Status

구현과 검증을 마쳤다. 항목별 결과는 [RFC-0015 검증 보고서](../../reports/release-validation/rfc-0015-incremental-native-selection.md)에 있다.

## Known Limitations

- 제네릭 본문이 있는 프로그램은 편집마다 import 폐쇄 전체를 다시 선택한다. 25모듈·500함수 프로젝트에서 모듈 하나를 고친 검사가 19 ms 걸렸다. 제네릭이 없으면 7 ms다.
- Cranelift target은 호스트로 고정돼 있어 세션 안에서 바뀌지 않는다. `[native] include-dirs`는 Salsa 입력이라 바뀌면 다시 계산한다.
- 없는 모듈을 가져오는 `E4002`의 문구는 그 파일을 혼자 검사할 때와 프로젝트의 일부로 검사할 때 다르다. CLI도 같다. 서버는 파일마다 검사하므로 앞의 문구를 쓴다.

## Related Documents

[RFC-0015 — 증분 MCP 검사에서 네이티브 선택 분석 재사용](../../rfcs/0015-incremental-mcp-native-selection.md) · [ADR-0015 — 결정](../../adr/0015-incremental-mcp-native-selection.md) · [AI 도구 구조](../../architecture/ai-native-toolchain.md)
