---
title: 증분 검사에서 네이티브 선택 요약을 재사용한다
id: DESIGN-TOOL-003
type: design
status: review
implementation: partial
since: pending
last-reviewed: 2026-12-28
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

가상 파일 Salsa DB에서 MIR, 직접 의존 MIR, 모듈 export 입력을 추적한다. import 순환은 오류로 거부한다. MCP와 LSP는 각 서버 DB 안에서만 결과를 재사용한다.

## Invariants

- import closure와 summary 전파는 dependency-first 순서다.
- 모듈 요약 키는 resolver가 정한 canonical module name과 선언 이름으로 결정한다. `FuncId`, MIR 배열 인덱스, 파일 경로, span을 stable identity로 사용하지 않는다.
- native export 값은 span을 포함하지 않는다. `E4017` 등 진단은 현재 MIR과 현재 `SourceFile`로 다시 만든다.
- 모듈 summary 동치에는 downstream 선택에 영향을 주는 타입·함수·메서드 인터페이스와 native export를 비교한다. 함수 본문만 달라지고 이 인터페이스와 export가 같으면 후속 모듈 전파는 Salsa early cutoff로 멈춘다.
- 누락된 직접 의존 DB 또는 closure/summary 순서 불일치는 전체 `native_codegen_diagnostics` 경로로 폴백한다.
- generic 본문이 없는 비순환 그래프는 dependency-first 한 번의 선택 패스로 처리한다. generic 본문은 importer가 제공하는 구체 타입으로 특수화되어 dependency에 native export를 되돌려 보낼 수 있으므로, 해당 closure는 전체 export가 안정될 때까지 고정점 경로를 사용한다.

## Data Structures

`VirtualFile`과 `VirtualDeps`는 Salsa 입력이다. `prepare_native_module`은 한 모듈의 최신 MIR을 읽어 `prepare_native_mir` 결과를 tracked query로 돌려준다.

`NativeSelectionSummary`는 transitive dependency-first 모듈별 prepared MIR, canonical module name, span 없는 `NativeExport` map을 보유한다. Salsa 출력 동치는 MIR 전체 `Eq`가 아니라 downstream 선택 인터페이스와 export map으로 비교한다. 메서드 인터페이스에는 target type, signature, 소유권 매개변수가 들어간다.

## Algorithms

1. import closure의 각 모듈에 대해 `prepare_native_module`을 호출한다. Salsa는 각 모듈의 MIR query 의존성을 기록한다. 가져온 상수의 값은 그 MIR의 `imported_consts`에 들어 있다.
2. 각 모듈의 `native_selection_summary`는 직접 의존 summary를 dependency-first 순서로 합치고, 현재 모듈만 선택해 native exports를 계산한다.
3. summary 출력이 인터페이스와 native export에서 같으면 Salsa early cutoff가 importer 재계산을 멈춘다. export 변경은 해당 역의존 경로에 전파된다.
4. generic 본문이 없는 검사 루트는 cached dependency exports와 현재 준비 MIR로 한 번 선택한다. generic 본문이 있는 closure는 importer의 concrete implementation이 dependency의 generic specialization을 지원할 수 있도록 전체 export 고정점 경로를 사용한다. 진단을 summary에 넣지 않고 현재 source spans로 생성한다.
5. summary 입력이 불완전하거나 closure 순서와 결과가 맞지 않으면 전체 계산 경로로 돌아간다.

MCP와 LSP는 모두 Tarjan의 강한 연결 요소(SCC)로 가져온 파일의 `VirtualDeps`를 먼저 준비하고, 비순환 가져오기에만 의존성 입력을 채워 한 번에 저장한다. 패키지 안(`prepare_package_deps_all`)과 패키지 밖 모두 같은 규칙을 따른다. 서로를 가져오는 강한 연결 요소 안의 가져오기와 자기 자신을 가져오는 선언은 `VirtualDeps.imports`에 넣지 않고 `VirtualDeps.errors`에 순환 가져오기 오류(`E4002`)로 기록한다. 따라서 입력 그래프는 항상 비순환 DAG로 유지되고, 어느 파일에서 시작해도 저장하는 형태가 같으며, 본문만 바뀐 편집 한 번은 편집한 파일의 텍스트 입력 하나만 바꾼다.

MCP는 파일의 `use` 목록이 실제로 바뀌거나 파일이 추가·제거될 때만 import 그래프 세대를 올려 의존성 캐시를 갱신한다. 본문만 바뀐 편집에서는 캐시를 재사용하고, `module_closure`는 이미 완성된 `VirtualDeps`를 읽기만 하므로 순환이나 불필요한 재기록이 생기지 않는다. LSP는 한 번의 준비에서 디렉터리마다 매니페스트를 한 번 찾고, 패키지 준비 결과의 모든 모듈을 같은 준비 패스에서 재사용한다.

## Interfaces and Contracts

`native_module_selection`은 dependency-first prepared modules와 해당 dependency exports를 받아 마지막 모듈의 진단 및 native exports를 계산한다. `native_codegen_diagnostics`는 CLI 및 안전한 폴백을 위해 프로젝트 전체 입력을 받는다. `native_codegen_selection`은 같은 계산에서 프로젝트 전체 native exports도 돌려주며, CLI의 작업 공간 빌드가 LLVM 함수 선택과 Cranelift 모듈 병렬 컴파일에 재사용한다. 전체 계산의 고정점 반복은 호출하는 이름들의 입력이 바뀐 모듈만 다시 선택한다.

## Error Handling and Edge Cases

순환 import(두 파일, 세 파일 이상, 자기 자신, 패키지 안과 밖 모두)는 의존성 준비 단계에서 `VirtualDeps.imports` 대신 `VirtualDeps.errors`에 기록해 Salsa 질의 순환을 막고 HIR에서 `use` 경로 위치의 `E4002`로 보고한다. MIR 또는 dependency metadata가 빠지면 native summary를 신뢰하지 않고 전체 선택 경로를 사용한다. 루트 MIR이 유효하지 않으면 native 선택을 건너뛰고 앞 단계 진단만 반환한다.

## Performance Considerations

짧은 단일 파일 검사는 실행 시간이 아니라 실행한 Salsa 질의로 검증한다. 바뀐 버퍼 하나의 검사는 `parse_virtual_file`·`analyze_virtual_file`·`check_virtual_file`을 한 번씩 실행하고, 같은 버퍼를 다시 검사하면 질의를 실행하지 않는다. 벽시계 10ms gate는 병렬 테스트에서 스레드가 선점된 시간까지 재므로 평소 1–2ms인 검사가 20–46ms로 실패했다. 10k 증분 검사 Release 10ms·Debug 100ms gate는 여러 편집의 중앙값으로 유지한다. 요약 equality에서 span을 빼되 diagnostics 자체를 저장하지 않는다. 영속 캐시는 별도 RFC/ADR로 결정한다.

## Testing and Verification

- [`mcp_self_healing_tests.rs`](../../../crates/avocet-mcp/tests/mcp_self_healing_tests.rs)는 Salsa의 `WillExecute` 이벤트로 짧은 단일 파일 검사가 앞 단계 질의를 한 번씩만 실행하고, 같은 버퍼를 다시 검사하면 캐시만 쓰는지 검사한다.
- [`avocet-lsp`의 `server.rs`](../../../crates/avocet-lsp/src/server.rs)와 [`avocet-mcp`의 `server.rs`](../../../crates/avocet-mcp/src/server.rs)의 단위 테스트는 Salsa revision으로 편집 한 번에 바뀌는 입력이 하나인지와 순환 가져오기(두 파일, 세 파일 이상, 자기 자신, 패키지 안과 밖, 편집으로 순환 생성·해소, 무관한 모듈의 증분 재검사 유지)의 진단과 안정된 저장 형태를 검사한다.
- [`mcp_sibling_modules_tests.rs`](../../../crates/avocet-mcp/tests/mcp_sibling_modules_tests.rs)는 imported unsupported body, dependency native export 변경 전파, 편집 후 진단 span 갱신을 검사한다.
- [`mcp_symbol_and_slice_tests.rs`](../../../crates/avocet-mcp/tests/mcp_symbol_and_slice_tests.rs)는 10k fixture에서 incremental `avocet_check` 지연 게이트를 측정한다.
- [`language_generic_inference_e2e.rs`](../../../crates/avocet-cli/tests/language_generic_inference_e2e.rs)는 라이브러리 generic trait bound가 앱의 구현을 호출하는 경우를 `check`, JIT, Debug 및 Release에서 검사한다.
- [`ffi_c_tests.rs`](../../../crates/avocet-codegen-cranelift/tests/ffi_c_tests.rs)는 strict allocation audit 경로를 검사한다.

## Implementation Status

`avocet-mcp::db`가 Salsa MIR 준비와 dependency summary를 캐시한다. `avocet-mcp::server`가 closure dependency 연결을 보존한다. `avocet-codegen-cranelift::jit_project`는 generic 본문이 없는 closure에서 dependency-first one-pass selection을 수행하고, generic 본문이 있으면 전체 export 고정점 경로로 폴백한다. Cranelift 전체 테스트와 MCP 테스트(10k symbol/slice 성능 테스트 제외)는 통과했다. 해당 10k 테스트 안의 증분 `avocet_check` gate는 통과했지만 별도 slice-context 10ms assertion은 Windows 실행에서 실패했다. 전체 differential matrix 및 Linux ASAN/LSAN은 아직 미검증이다.

## Known Limitations

전체 native diagnostic 결과와 증분 경로를 모든 다이아몬드·export 제거·설정 변경 조합에서 차등 검증하는 테스트가 더 필요하다. Cranelift target/config는 현재 MCP 검사에서 session 내 고정 입력으로 사용되며, DB 입력 변경에 따른 전환은 따로 노출하지 않는다.

## Related Documents

[RFC-0015 — 증분 MCP 검사에서 네이티브 선택 분석 재사용](../../rfcs/0015-incremental-mcp-native-selection.md) · [ADR-0015 — 결정 검토안](../../adr/0015-incremental-mcp-native-selection.md) · [AI 도구 구조](../../architecture/ai-native-toolchain.md)
