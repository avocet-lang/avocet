# Hotfix: 서로를 가져오는 파일을 검사하면 MCP 서버가 종료됨

상태: `completed` | 담당: `미정` | 작성일: `2026-12-27` | 완료일: `2026-12-28`

## 문제

### 현재 동작

패키지 밖의 두 파일이 서로를 `use`할 때 `avocet_check`를 부르면 Salsa가 패닉을 일으키고 `avocet mcp` 프로세스가 종료 코드 101로 끝난다. 클라이언트는 그 요청의 응답을 받지 못하고 연결도 끊긴다.

같은 파일을 LSP로 열면 종료되지는 않지만 순환을 알리지 않는다. 대신 상대 모듈의 호출을 네이티브 코드로 만들 수 없다는 `E4017`을 낸다.

### 기대 동작

- MCP와 LSP가 순환 가져오기를 오류 진단으로 알리고 계속 동작한다.
- 진단 코드와 위치가 CLI의 `check`와 같다.

### 재현

```avocet
// a.avo
use b
pub fn fa(n: i64) -> i64 { return b.fb(n) }
```

```avocet
// b.avo
use a
pub fn fb(n: i64) -> i64 { return a.fa(n) }
```

두 파일을 `Avocet.toml`이 없는 곳에 둔다.

| 경로 | 현재 결과 |
| --- | --- |
| `avocet check a.avo` | `b.avo:1:5`에 `E4002`(`Undefined module 'a'`), 종료 코드 1 |
| `avocet mcp`에서 두 파일로 `avocet_check` 호출 | `salsa-0.18.0/src/runtime.rs:336`에서 패닉(`Box<dyn Any>`), 종료 코드 101 |
| `avocet lsp`에서 두 파일을 열기 | `a.fa`와 `b.fb` 호출에 `E4017`. 순환은 언급하지 않음 |

## 영향과 원인

- 영향받는 사용자·기능·타깃: MCP로 검사하는 에이전트, LSP를 쓰는 편집기. 실행 결과에는 영향이 없다.
- 원인 판단:
  - 패키지 밖의 순환: `McpServer::deps_for`가 이미 저장된 `file_deps`를 연결하고, `McpServer::module_closure`가 `deps: None`이던 항목을 `update_virtual_deps`로 채워 넣어 `VirtualDeps` 입력 그래프에 순환이 생겼다. 이로 인해 `analyze_virtual_file` → `import_registry` → `export_package_module` → `analyze_virtual_file` (및 `native_selection_summary`)가 자기 자신을 다시 호출해 Salsa가 `Cycle` 패닉(`Box<dyn Any>`)을 일으켰다. `20afce4`의 백트레이스에서 이 순환을 확인했다.
  - 패키지 밖 LSP: `LspServer::prepare_deps`가 Tarjan SCC로 순환 묶음 안의 가져오기에 `deps: None`만 두고 `VirtualDeps.errors`를 기록하지 않아 `standalone_export`로 HIR·MIR을 통과한 뒤 Cranelift `native_codegen_diagnostics`에서 `E4017`을 냈다.
  - 패키지 안 순환: `db::prepare_package_deps_all`이 시작 파일 기준 DFS `active` 집합으로 역간선 한쪽만 거부해, LSP에서 두 파일을 순서대로 열면 `VirtualDeps`가 번갈아 덮어써지며 어느 파일에서도 진단이 보이지 않는 경로가 있었고, MCP의 `package_deps_cache`는 상대 파일의 `use` 변경을 반영하지 못해 순환 해소 뒤에도 낡은 오류를 유지할 수 있었다.
- 근거: [`avocet-mcp`의 `server.rs`](../../../crates/avocet-mcp/src/server.rs)에서 `deps_for`는 이미 저장된 의존성을 연결하고, `module_closure`는 비어 있던 의존성을 나중에 채운다. LSP의 [`prepare_deps`](../../../crates/avocet-lsp/src/server.rs)는 순환 안의 가져오기에 의존성을 넣지 않아 중단되지 않지만, 오류도 추가하지 않는다.
- 명세상 제한인지 구현 결함인지: 구현 결함. [증분 네이티브 선택 설계](../../design/tooling/incremental-native-selection.md)는 순환 import가 오류로 차단된다고 전제한다. 결함이 처음 들어온 커밋은 확인하지 않았다.

## 범위

### 포함

- 패키지 밖의 순환 가져오기를 다루는 MCP와 LSP의 의존성 준비 및 진단
- 두 파일의 순환, 세 파일 이상의 순환, 자기 자신을 가져오는 파일

### 제외

- 순환 가져오기의 허용
- CLI 진단 문구의 변경. 패키지 경로는 `Cyclic import of module`로, 패키지 밖은 `Undefined module`로 다르게 알리지만 이 계획에서는 통일하지 않는다.

## 관련 계약과 설계

- 명세: 변경 없음
- 설계 또는 ADR: [증분 네이티브 선택](../../design/tooling/incremental-native-selection.md)의 Known Limitations, [ADR-0015](../../adr/0015-incremental-mcp-native-selection.md)
- 기존 회귀 테스트·사례: LSP에는 순환에서 중단되지 않는지 보는 단위 테스트가 있다. MCP에는 순환을 검사하는 테스트가 없다.

## 수정 계획

1. [x] 백트레이스로 순환하는 질의를 확인하고, 패키지 안의 순환도 MCP와 LSP에서 오류로 끝나는지 확인한다.
2. [x] MCP가 `VirtualDeps`를 순환 없이 저장하게 한다. LSP의 `prepare_deps`와 같은 방식을 쓸 수 있는지 먼저 검토한다.
3. [x] MCP와 LSP가 CLI와 같은 코드와 위치로 순환을 알리게 한다.
4. [x] 두 서버에 회귀 테스트를 추가한다. 순환을 고친 편집 뒤에 오류가 사라지는지도 검사한다.
5. [x] 설계 문서의 Known Limitations와 이 계획의 결과를 갱신한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 재현 사례 | 위 두 파일을 `avocet mcp`와 `avocet lsp`로 검사 | 프로세스가 유지되고 `check`와 같은 진단을 냄 | 통과. MCP는 종료 코드 0이고 `b.avo:1:5`의 `E4002`가 `check`와 같음. MCP는 `a.avo:1:5`도 함께 알림. LSP는 단위 테스트로 확인 |
| 관련 회귀 | `cargo test -p avocet-mcp -p avocet-lsp` | 모두 통과 | 67건 통과(nextest) |
| 편집 지연 | [LSP hover 지연](2026-12-27-lsp-hover-latency.md)의 측정 | 10ms 기준을 유지 | 통과. 1만 줄 Release에서 hover 1.0 ms, `didChange` 3.0 ms, MCP 증분 검사 3.1 ms |
| 포맷·문서 검사 | `cargo fmt --check`, `python tools/check-docs.py` | 통과 | 통과. `cargo clippy -p avocet-mcp -p avocet-lsp --all-targets -- -D warnings`도 경고 0건 |

## 위험과 복구

- 회귀 가능성이 있는 영역: 간접으로 가져온 타입의 진단, 편집 뒤의 증분 재검사 범위
- 실패 시 복구 또는 변경 되돌리기: 의존성 준비와 진단 변경을 함께 되돌린다.
- 배포 순서나 호환성 제약(해당 시): 없음

## 결과

MCP와 LSP의 의존성 준비를 Tarjan 강한 연결 요소(SCC) 기반의 비순환 `VirtualDeps` 저장으로 통일하고, 순환 가져오기를 `VirtualDeps.errors`로 보고하도록 구현했다.

- **공통 패키지 경로 (`crates/avocet-mcp/src/db.rs`):** `prepare_package_deps_all`을 Tarjan SCC로 바꿔 두 파일·세 파일 이상·자기 자신 순환의 모든 순환 간선을 `VirtualDeps.imports`에서 빼고 `VirtualDeps.errors`에 `Cyclic import of module '<name>'.`로 기록한다. 어느 파일에서 시작해도 저장 형태가 같아지고, LSP에서도 패키지 순환 파일이 `E4002`를 놓치지 않는다.
- **MCP (`crates/avocet-mcp/src/server.rs`):** 패키지 밖의 로컬 의존성 준비에 `prepare_local_deps`(Tarjan SCC)를 도입하고 `module_closure`의 `VirtualDeps` 재기록을 제거해 순환 입력 생성을 원천 차단했다. 파일 추가·제거 또는 `use` 목록이 실제로 바뀔 때만 `graph_generation`을 올려 `local_deps_cache`·`package_deps_cache`를 무효화하므로, 본문 편집에서는 기존 캐시와 단일 Salsa revision 갱신을 유지하고 순환 편집 뒤에도 무관한 모듈의 `VirtualDeps`는 바뀌지 않는다.
- **LSP (`crates/avocet-lsp/src/server.rs`):** `prepare_deps`에서 SCC 내부 간선과 자기 자신 가져오기를 `deps: None`으로 남기지 않고 `VirtualDeps.errors`에 기록해 `E4017` 대신 CLI와 같은 `E4002`와 `use` 경로 위치(1-based `line:col` / LSP 0-based range)를 내도록 고쳤다. `package_deps_for`도 `prepare_package_deps_all` 결과를 같은 `DepsWalk`에서 재사용한다.
- **회귀 테스트:** `crates/avocet-mcp/src/server.rs`, `crates/avocet-mcp/tests/mcp_sibling_modules_tests.rs`, `crates/avocet-mcp/tests/mcp_self_healing_tests.rs`, `crates/avocet-lsp/src/server.rs`, `crates/avocet-lsp/tests/lsp_package_dependency_tests.rs`에 두 파일·세 파일 이상·자기 자신·패키지 안 순환, 편집으로 순환 생성·해소, 무관한 모듈의 Salsa 캐시·revision 유지를 검증하는 테스트를 추가했다.
- **진단 수의 차이:** CLI는 시작 파일에서 순환을 닫는 `use` 하나만 알리고, MCP와 LSP는 순환에 속한 모든 `use`를 알린다. 코드와 위치 형식은 같다.
- **미검증 항목:** Windows x86-64에서만 확인했다. 전체 작업 공간 테스트는 실행하지 않았다.

이후 관련 범위의 회귀를 통과했다. [회귀 검증](../../reports/release-validation/0.1.8-hotfix-regression-2.md)
