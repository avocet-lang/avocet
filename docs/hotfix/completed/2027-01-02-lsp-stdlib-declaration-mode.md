# Hotfix: `avocet-lsp`가 `stdlib/std/*.avo`를 표준 라이브러리 선언 모드로 인식하지 못함

상태: `completed` | 담당: `Antigravity` | 작성일: `2027-01-02` | 완료일: `2027-01-02`

## 문제

### 현재 동작

VS Code Avocet 확장(`avocet-lsp`)으로 [`stdlib/std/http.avo`](../../../stdlib/std/http.avo) 등 표준 라이브러리 선언 파일을 열면 `extern struct` 선언마다 `E4036` 오류가 보고된다.

```text
'extern struct Server' is outside the standard library.avocet(E4036)
'extern struct Request' is outside the standard library.avocet(E4036)
```

또한 일반 사용자 HIR 하강기가 `extern fn`을 건너뛰고 `extern struct`를 거부하므로, 편집기의 문서 심볼(Outline), `extern struct` 필드 호버, 선언 파일 내부 정의 이동(`Request`·`Deserialize` 등)도 동작하지 않았다.

### 기대 동작

- 사용자 패키지(`Avocet.toml`) 밖의 `stdlib/std/*.avo` 파일을 `avocet-lsp`로 열면 표준 라이브러리 선언 모드로 인식해 정상 선언 파일에서 `E4036`이 발생하지 않는다.
- 선언 파일 안의 실제 선언 위반(허용되지 않는 `fn` 본문, 중복 선언, 미정의 타입·트레이트 등)과 계약 위반(`requires`·`ensures`)은 편집 중 실시간으로 진단한다.
- 같은 `stdlib/std/` 디렉터리의 형제 버퍼 편집 내용이 즉시 반영되며, 프로세스 전역 내장 표준 라이브러리 카탈로그(`CATALOG`)는 교체하지 않는다.
- 문서 심볼, 호버(`extern struct` 필드 주석 포함), 자동완성, 정의 이동이 선언 파일에서 동작한다.
- 사용자 패키지(`Avocet.toml`) 안의 `stdlib/std/*.avo`와 `avocet check`·`avocet build`의 사용자 코드 `E4036` 거부는 유지한다.

### 재현

Avocet 저장소 또는 배포 패키지의 `stdlib/std/http.avo`를 VS Code 확장(`avocet lsp`)으로 열면 `pub extern struct Server {}`와 `pub extern struct Request {}`에 `E4036` 진단이 표시된다.

## 영향과 원인

- 영향받는 사용자·기능·타깃: 표준 라이브러리 선언(`stdlib/std/*.avo`)을 읽거나 수정하는 VS Code·LSP 사용자. 컴파일러·런타임 코드 생성에는 영향이 없다.
- 원인 판단: [`server.rs`](../../../crates/avocet-lsp/src/server.rs)의 `check_document`가 열린 파일이 표준 라이브러리 선언인지 구분하지 않고 일반 사용자 파일 경로(`check_virtual_file` → HIR 하강)로 넘겼다. 일반 HIR 하강기([`lower.rs`](../../../crates/avocet-hir/src/lower.rs))는 `ast::Item::ExternStruct`에 대해 경로와 무관하게 항상 `E4036`을 발생시킨다.
- 근거: [`lower.rs`](../../../crates/avocet-hir/src/lower.rs)의 `ast::Item::ExternStruct` 분기, [`stdlib.rs`](../../../crates/avocet-hir/src/stdlib.rs)의 `Catalog::read`, [`declarations-and-bindings.md`](../../design/stdlib/declarations-and-bindings.md) 및 [`stdlib/README.md`](../../../stdlib/README.md).
- 명세상 제한인지 구현 결함인지: 언어 명세는 사용자 코드의 `extern struct`를 `E4036`으로 금지한다. 표준 라이브러리 선언 파일 자체에 대한 LSP 편집 지원 누락이다.

## 범위

### 포함

- `avocet-hir`에 프로세스 전역 내장 카탈로그를 변경하지 않는 단일 모듈 선언·계약 검사 API(`Catalog::read_with_diagnostics`, `check_module_declarations`, `module_contract_problems`) 추가.
- `avocet-lsp`에 `Avocet.toml` 밖의 `stdlib/std/*.avo` 판별 및 선언 모드 진단·문서 심볼·호버·자동완성·정의 이동 구현.
- `avocet-hir` 단위 테스트와 `avocet-lsp` 통합 테스트 추가.
- [`declarations-and-bindings.md`](../../design/stdlib/declarations-and-bindings.md)와 [`stdlib/README.md`](../../../stdlib/README.md) 갱신.

### 제외

- `avocet check`·`avocet build` 등 CLI의 사용자 코드 검사 규칙 변경(기존대로 `E4036` 유지).
- 사용자 파일의 `use std.*`가 디스크의 `stdlib/std/*.avo`로 내장 카탈로그를 가리는 동작(기존 불변식 유지).
- `crates/avocet-hir/src/builtin_methods/*.avo` 전용 LSP 모드.

## 관련 계약과 설계

- 명세: [외부 함수 선언](../../spec/avocet-spec.ko.md#외부-함수-선언)
- 설계 또는 ADR: [표준 라이브러리 선언과 내장 구현의 연결](../../design/stdlib/declarations-and-bindings.md), [ADR-0036](../../adr/0036-stdlib-declarations-as-source.md)
- 기존 회귀 테스트·사례: [`std_declarations_tests.rs`](../../../crates/avocet-hir/tests/std_declarations_tests.rs), [`lsp_package_dependency_tests.rs`](../../../crates/avocet-lsp/tests/lsp_package_dependency_tests.rs)의 `indexed_std_sources_do_not_shadow_builtin_imports`

## 수정 계획

1. [x] `avocet-hir`에서 전역 `CATALOG`를 건드리지 않고 대상 모듈의 선언과 계약 오류만 추려 반환하는 `check_module_declarations` 및 `module_contract_problems`를 추가한다.
2. [x] `avocet-lsp`에서 `Avocet.toml` 밖의 `stdlib/std/*.avo`를 표준 라이브러리 선언 모드로 판별하고, 내장 소스 + 디스크 형제 파일 + 열린 LSP 버퍼를 합쳐 진단하며 심볼·호버·자동완성·정의 이동을 연결한다.
3. [x] 저장소 전체 `stdlib/std/*.avo` 무오류, 잘못된 선언·계약 및 형제 버퍼 실시간 반영, 사용자 패키지 내부 `E4036` 유지, LSP 기능 회귀 테스트를 추가한다.
4. [x] 설계 문서·`stdlib/README.md`와 이 hotfix 결과를 갱신하고 포맷·린트·문서 검사를 실행한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 재현 사례 및 LSP 선언 모드 | `cargo test -p avocet-lsp --test lsp_stdlib_declaration_mode_tests` | 저장소 전체 `stdlib/std/*.avo` 진단 0건, 편집·계약·형제 버퍼·사용자 패키지 격리·심볼·호버·자동완성·정의 이동 통과 | 4건 통과 |
| HIR 표준 라이브러리 선언 테스트 | `cargo test -p avocet-hir --test std_declarations_tests` | 모두 통과 | 15건 통과 |
| LSP 단위·프로토콜·패키지 회귀 | `cargo test -p avocet-lsp --lib`, `--test lsp_protocol_tests`, `--test lsp_package_dependency_tests` | 관련 테스트 통과 | 단위 7건·프로토콜 12건·패키지 10건 통과 (`lsp_package_dependency_tests`의 Git 스냅샷 테스트 2건은 샌드박스 환경의 로컬 Git 태그 조회 차단 `SOURCE_UNAVAILABLE`로 미검증) |
| 표준 라이브러리 정합성 | `cargo xtask std check`, `cargo xtask std verify-bindings` | 0 오류 | 통과 (`91 functions, 16 types`, `120 implementations match`) |
| 포맷·린트·문서 검사 | `cargo fmt --check`, `cargo clippy -p avocet-hir -p avocet-lsp --tests -- -D warnings`, `.venv\Scripts\python.exe tools/check-docs.py` | 경고·문제 0건 | 통과 |

## 위험과 복구

- 회귀 가능성이 있는 영역: `stdlib/std/*.avo`와 같은 작업 공간의 일반 사용자 파일이 `use std.*`를 해석할 때 내장 표준 라이브러리가 가려지는지 여부, 사용자 패키지 내부 `stdlib/std/*.avo` 경로의 `E4036` 우회 여부.
- 실패 시 복구 또는 변경 되돌리기: `LspServer::stdlib_declaration_module` 분기를 제거하면 기존 사용자 파일 검사 경로로 되돌아간다.
- 배포 순서나 호환성 제약: VS Code 확장이 실행하는 `avocet` 바이너리를 다시 빌드하고 편집기(또는 LSP)를 재시작해야 반영된다.

## 결과

다음 파일을 수정·추가하고 검증을 완료했다.

- [`crates/avocet-hir/src/lower/std_contracts.rs`](../../../crates/avocet-hir/src/lower/std_contracts.rs): `checked_std_fn`의 `&'static` 제약을 제거하고 `module_contract_problems`를 분리했다.
- [`crates/avocet-hir/src/stdlib.rs`](../../../crates/avocet-hir/src/stdlib.rs): `Catalog::read_with_diagnostics`와 `check_module_declarations`를 추가했다.
- [`crates/avocet-hir/tests/std_declarations_tests.rs`](../../../crates/avocet-hir/tests/std_declarations_tests.rs): 대상 모듈 선언·계약 오류 보고 및 형제 모듈 오류 격리 테스트를 추가했다.
- [`crates/avocet-lsp/src/server.rs`](../../../crates/avocet-lsp/src/server.rs): `stdlib_declaration_module`, `stdlib_sibling_files`, `stdlib_declaration_sources`를 추가하고 진단·호버·정의 이동·자동완성·문서 심볼에 선언 모드를 연결했다.
- [`crates/avocet-lsp/src/features.rs`](../../../crates/avocet-lsp/src/features.rs): `declared_member_at`에 `ExternStruct`를 포함하고 선언 모드용 심볼·호버·자동완성·정의 조회 도우미를 추가했다.
- [`crates/avocet-lsp/tests/lsp_stdlib_declaration_mode_tests.rs`](../../../crates/avocet-lsp/tests/lsp_stdlib_declaration_mode_tests.rs): 선언 모드 통합 테스트 4건을 추가했다.
- [`docs/design/stdlib/declarations-and-bindings.md`](../../design/stdlib/declarations-and-bindings.md), [`stdlib/README.md`](../../../stdlib/README.md): LSP 선언 모드 동작과 테스트 링크를 반영했다.

남은 제한: 샌드박스 환경에서 `lsp_package_dependency_tests`의 Git 스냅샷 테스트 2건(`lsp_refreshes_git_snapshot_on_the_next_request_after_lock_update`, `unresolved_git_dependencies_remain_limited_and_read_only`)은 로컬 Git 태그 조회가 차단되어 미검증 상태로 남았다.
