# Hotfix: 서로를 가져오는 파일을 검사하면 MCP 서버가 종료됨

상태: `draft` | 담당: `미정` | 작성일: `2026-12-27`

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
- 원인 판단: MCP가 패키지 밖의 가져오기를 저장할 때 순환을 확인하지 않아 `VirtualDeps` 입력이 서로를 가리킨다. 이 입력을 따라가는 Salsa 질의가 자기 자신을 다시 불러 중단된다. 소스를 읽고 내린 판단이며, 백트레이스로 해당 질의를 확인하지는 않았다.
- 근거: [`avocet-mcp`의 `server.rs`](../../crates/avocet-mcp/src/server.rs)에서 `deps_for`는 이미 저장된 의존성을 연결하고, `module_closure`는 비어 있던 의존성을 나중에 채운다. LSP의 [`prepare_deps`](../../crates/avocet-lsp/src/server.rs)는 순환 안의 가져오기에 의존성을 넣지 않아 중단되지 않지만, 오류도 추가하지 않는다.
- 명세상 제한인지 구현 결함인지: 구현 결함. [증분 네이티브 선택 설계](../design/tooling/incremental-native-selection.md)는 순환 import가 오류로 차단된다고 전제한다. 결함이 처음 들어온 커밋은 확인하지 않았다.

## 범위

### 포함

- 패키지 밖의 순환 가져오기를 다루는 MCP와 LSP의 의존성 준비 및 진단
- 두 파일의 순환, 세 파일 이상의 순환, 자기 자신을 가져오는 파일

### 제외

- 순환 가져오기의 허용
- CLI 진단 문구의 변경. 패키지 경로는 `Cyclic import of module`로, 패키지 밖은 `Undefined module`로 다르게 알리지만 이 계획에서는 통일하지 않는다.

## 관련 계약과 설계

- 명세: 변경 없음
- 설계 또는 ADR: [증분 네이티브 선택](../design/tooling/incremental-native-selection.md)의 Known Limitations, [ADR-0015](../adr/0015-incremental-mcp-native-selection.md)
- 기존 회귀 테스트·사례: LSP에는 순환에서 중단되지 않는지 보는 단위 테스트가 있다. MCP에는 순환을 검사하는 테스트가 없다.

## 수정 계획

1. [ ] 백트레이스로 순환하는 질의를 확인하고, 패키지 안의 순환도 MCP와 LSP에서 오류로 끝나는지 확인한다.
2. [ ] MCP가 `VirtualDeps`를 순환 없이 저장하게 한다. LSP의 `prepare_deps`와 같은 방식을 쓸 수 있는지 먼저 검토한다.
3. [ ] MCP와 LSP가 CLI와 같은 코드와 위치로 순환을 알리게 한다.
4. [ ] 두 서버에 회귀 테스트를 추가한다. 순환을 고친 편집 뒤에 오류가 사라지는지도 검사한다.
5. [ ] 설계 문서의 Known Limitations와 이 계획의 결과를 갱신한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 재현 사례 | 위 두 파일을 `avocet mcp`와 `avocet lsp`로 검사 | 프로세스가 유지되고 `check`와 같은 진단을 냄 | 미실행 |
| 관련 회귀 | `cargo test -p avocet-mcp -p avocet-lsp` | 모두 통과 | 미실행 |
| 편집 지연 | [LSP hover 지연](completed/2026-12-27-lsp-hover-latency.md)의 측정 | 10ms 기준을 유지 | 미실행 |
| 포맷·문서 검사 | `cargo fmt --check`, `python tools/check-docs.py` | 통과 | 미실행 |

## 위험과 복구

- 회귀 가능성이 있는 영역: 간접으로 가져온 타입의 진단, 편집 뒤의 증분 재검사 범위
- 실패 시 복구 또는 변경 되돌리기: 의존성 준비와 진단 변경을 함께 되돌린다.
- 배포 순서나 호환성 제약(해당 시): 없음

## 결과

등록만 했다. 구현과 검증은 수행하지 않았다.
