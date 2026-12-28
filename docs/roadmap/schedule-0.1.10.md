# 0.1.10 주간 일정 — 패키지의 C 소스 빌드

## Objective

[RFC-0029](../rfcs/0029-native-build-support.md)의 1단계를 구현해 C 소스를 포함한 패키지를 수동 빌드 없이 사용할 수 있게 한다. patch 범위와 완료 조건은 [0.1 마일스톤](milestone-0.1.md#0110--패키지의-c-소스-빌드)에 둔다. 내부 구조는 [네이티브 빌드 설계](../design/tooling/native-build.md)를 따른다.

## Related Documents

- [0.1 마일스톤](milestone-0.1.md) · [RFC-0029](../rfcs/0029-native-build-support.md) · [ADR-0027](../adr/0027-declarative-native-builds.md)
- [네이티브 빌드 설계](../design/tooling/native-build.md) · [패키지 관리자 설계](../design/tooling/package-manager.md) · [작업 공간 빌드 캐시](../design/tooling/workspace-build-cache.md) · [FFI 설계](../design/runtime/ffi.md)
- [매니페스트 표준](../spec/package-manifest.ko.md) · [CLI 레퍼런스](../reference/cli.md) · [빌드 안내서](../guides/avocet-build.md)
- [릴리스 기준](../quality/release-criteria.md)과 [릴리스 절차](../guides/contributing/release-process.md)

## Tasks

### 선행 작업

| 작업 | 먼저 끝나야 하는 작업 | 이유 |
| --- | --- | --- |
| 전체 | 0.1.8의 PKG-1, PKG-2 | 잠긴 그래프와 변하지 않는 소스 스냅샷을 빌드 입력으로 쓴다. |
| w2 | [0.1.8-w11](schedule-0.1.8.md#018-w11--rust-없는-windows-네이티브-빌드-tool-5)(TOOL-5) | MSVC와 Windows SDK 탐색 모듈을 확장한다. |
| w4의 툴체인 헤더 처리 | [0.1.9-w3](schedule-0.1.9.md#019-w3--매개변수-투영과-헤더-배포-ffi-13)(FFI-13) | 배포된 헤더의 위치와 내용을 빌드 키에 넣는다. |
| w6의 활성화 | w1~w5 | 캐시 검증과 원자적 게시 없이 빌드를 허용하지 않는다. |
| w7의 `--offline`·`--frozen` 검증 | [0.1.8-w10](schedule-0.1.8.md#018-w10--오프라인-잠금-체크섬-수정-pkg-1)(PKG-1) | 지금은 Git 의존성에서 `--frozen`이 유효한 lockfile을 거부한다. |

### 작업 순서

주차는 작업 순서이며 달력 날짜는 착수할 때 정한다.

w6에서 통합할 때까지 `build`, `run`, `test`는 대상 플랫폼에 적용되는 `[[native.build]]`를 지원하지 않는다는 오류로 거부한다. 선언을 조용히 무시하거나 캐시 검증 없이 빌드하지 않는다.

`native_build_e2e`는 이 patch에서 새로 만드는 CLI 테스트다. 별도 표시가 없으면 Windows와 Linux에서 모두 실행한다.

### 0.1.10-w1 — 선언 파싱과 검증 (PKG-6)

- [ ] `[[native.build]]`의 모든 키를 파싱하고, 필수 키 누락, 모르는 키와 값, 잘못된 이름, 미지원 `cpp`·`static`을 줄 번호와 함께 거부한다.
- [ ] 대상 플랫폼의 항목을 고르고 패키지 경로 규칙, 소스 존재, 라이브러리 이름 충돌을 검사한다.
- [ ] 선언이 직렬화 왕복에서 유지되고, 선언이 없는 기존 매니페스트의 직렬화 결과와 declaration fingerprint가 바뀌지 않는다.
  - 검증: `cargo test -p avocet-pkg`

### 0.1.10-w2 — 도구 체인 탐색 (PKG-7)

- [ ] Windows에서 `INCLUDE`와 `LIB`가 없는 일반 셸과 개발자 명령 프롬프트 모두 MSVC와 Windows SDK를 찾는다. 여러 버전에서 올바른 버전을 고르고 불완전한 SDK를 건너뛴다.
- [ ] 0.1.8-w11의 탐색 모듈에 `cl.exe`와 헤더 탐색을 더하고, 정적 라이브러리 빌드 회귀를 통과한다.
- [ ] Linux에서 `AVOCET_CC`와 `cc`를 순서대로 찾는다.
- [ ] 도구 누락, 낮은 버전, 다른 아키텍처를 `NATIVE_TOOLCHAIN_UNAVAILABLE`로 보고한다.
  - 검증: `cargo test -p avocet-codegen-cranelift`; `cargo test -p avocet-cli --test packages_library_build_e2e`; PowerShell, `cmd`, Git Bash에서 탐색 확인

### 0.1.10-w3 — C 공유 라이브러리 빌드 (PKG-7)

- [ ] 셸 없이 컴파일러와 링커를 호출해 Debug와 Release 공유 라이브러리를 만든다. 옵션을 바꾸는 환경 변수가 결과에 영향을 주지 않는다.
- [ ] Windows DLL이 두 프로필에서 `/MD`를 쓰고 import library를 만들며, `user32`가 필요한 DLL을 링크한다.
- [ ] Linux 라이브러리에 `soname`이 있고, 정의되지 않은 심볼이 링크 오류가 된다.
- [ ] 이름이 같은 소스, 공백과 한글이 있는 경로, 컴파일·링크 실패의 진단을 확인한다.
  - 검증: `cargo test -p avocet-cli`; `dumpbin /dependents`와 `readelf -d`로 산출물 확인

### 0.1.10-w4 — 헤더 추적과 캐시 키 (PKG-8)

- [ ] MSVC JSON과 GCC·Clang 의존 파일을 해석한다. 의존 정보를 얻지 못한 빌드는 실패한다.
- [ ] 입력이 같으면 컴파일러를 실행하지 않고, 소스, 직접·간접 헤더, 옵션, 도구, 먼저 검색되는 새 헤더의 변경마다 다시 빌드한다.
- [ ] 의존 패키지 밖의 헤더를 읽으면 `NATIVE_INPUT_OUTSIDE_PACKAGE`로 실패한다.
- [ ] 0.1.9에서 배포한 툴체인 헤더([RFC-0031](../rfcs/0031-native-tensor-abi.md#헤더-배포))는 도구 체인 헤더로 허용하고 내용을 빌드 키에 넣는다.
  - 검증: `cargo test -p avocet-cli`; 컴파일러 실행 횟수를 확인하는 회귀 테스트

### 0.1.10-w5 — 게시와 동시 실행 (PKG-8)

- [ ] 완성한 산출물만 원자적으로 게시하고, 같은 입력의 동시 빌드는 결과 하나를 공유한다.
- [ ] 컴파일 중, 게시 직전, 게시 직후의 강제 종료 뒤에도 다음 빌드가 성공한다.
- [ ] 산출물이나 `build-info.json`이 손상되면 다시 빌드한다. 빌드 중 입력이 바뀌면 게시하지 않는다.
- [ ] Git 스냅샷과 path 패키지의 소스 디렉터리가 변하지 않고, 변조한 스냅샷은 `SOURCE_INTEGRITY`를 유지한다.
  - 검증: `cargo test -p avocet-cli`의 네이티브 빌드 모듈 테스트. 다중 프로세스와 장애 주입을 포함한다. CLI 명령을 통한 확인은 w6에서 한다.

### 0.1.10-w6 — `build`와 `run` 통합 (PKG-6, PKG-9)

- [ ] Git·path 패키지의 `build`와 `run`이 Cranelift Debug와 LLVM Release에서 같은 결과를 낸다. 실행 파일과 공유 라이브러리를 다른 디렉터리로 옮겨도 실행된다.
- [ ] 라이브러리 패키지의 `build`가 C 소스를 빌드하고 C 오류를 보고하며 산출물 경로를 출력한다.
- [ ] C 소스나 헤더만 바꿔도 작업 공간 빌드 캐시가 빗나가고, 바뀐 것이 없으면 적중한다.
- [ ] w5의 동시 빌드, 강제 종료, 손상 복구를 `build` 명령으로 다시 확인한다.
- [ ] `-l`과 헤더에서 추론한 라이브러리 이름이 생성한 라이브러리와 충돌하지 않고, 기존 `[native]` 패키지의 동작이 유지된다.
- [ ] 기능을 활성화하는 변경에서 [매니페스트 표준](../spec/package-manifest.ko.md)의 영문·한국어판을 함께 갱신한다. 이 항목까지 마쳐야 PKG-6이 완료된다.
  - 검증: `cargo test -p avocet-cli --test native_build_e2e`; `cargo test -p avocet-cli --test ffi_native_dependencies_e2e`

### 0.1.10-w7 — `test`와 도구 계약 (PKG-9)

- [ ] `test`의 JIT가 생성한 라이브러리를 절대 경로로 읽고, 이름이 같은 시스템 라이브러리로 대신하지 않는다.
- [ ] `check`, `doc`, `pkg`, `--emit-obj`, LSP, MCP, WASM 빌드가 컴파일러를 실행하지 않는다.
- [ ] macOS와 크로스 컴파일 대상은 `NATIVE_TARGET_UNSUPPORTED`를 보고한다. 적용되는 선언이 없으면 기존처럼 빌드된다.
- [ ] `--offline`, `--locked`, `--frozen`에서 네이티브 빌드가 동작한다.
- [ ] CLI 레퍼런스와 안내서에 명령별 동작, 오류, 필요한 도구, Visual C++ 재배포 가능 패키지, 캐시 삭제 방법을 적는다.
  - 검증: `cargo test -p avocet-cli --test native_build_e2e`; `cargo test -p avocet-lsp`; `cargo test -p avocet-mcp`; macOS CI

### 0.1.10-w8 — `terminal` 이전과 릴리스 검증 (PKG-10)

- [ ] `terminal`의 별도 브랜치에서 새 선언으로 옮기고 `build`와 `test`를 통과한다. 최소 Avocet 버전을 `README.md`에 적는다.
- [ ] `todo`가 이 브랜치를 Git 의존성으로 사용해 `build`, `run`, `test`를 수동 빌드 단계 없이 통과한다. TUI의 화면, 키 입력과 클립보드도 확인한다.
- [ ] `terminal`의 처음 빌드와 캐시 적중 시간, 선언이 없는 작업 공간의 빌드 시간 변화를 측정한다.
- [ ] 결과를 보고서에 남기고 설계 문서의 구현 상태를 근거에 맞게 갱신한다.
- [ ] Avocet 0.1.10을 배포한 뒤 `terminal`의 기본 브랜치에 병합한다. 이전 Avocet은 새 선언을 읽지 못하므로 먼저 병합하지 않는다.
  - 검증: 공통 릴리스 기준의 전체 테스트; 실제 Git 의존성으로 두 플랫폼에서 실행

## Acceptance Criteria

- [ ] PKG-6~10이 [마일스톤](milestone-0.1.md#작업-정의-및-완료-조건)의 완료 조건과 테스트 또는 보고서로 연결된다.
- [ ] [RFC-0029의 검증 표](../rfcs/0029-native-build-support.md#verification)를 Windows MSVC와 Linux GNU에서 모두 통과한다.
- [ ] 매니페스트 표준의 영문·한국어판, 설계, CLI 레퍼런스, 안내서가 구현과 일치한다.
- [ ] `python tools/check-docs.py`와 [공통 릴리스 기준](../quality/release-criteria.md)을 통과한다.
- [ ] 실행하지 못한 플랫폼 검증과 미완료 조건은 이유와 후속 작업을 기록하고 완료로 표시하지 않는다.

## Status

제안. 구현을 시작하지 않았다. 선행 작업인 0.1.8의 PKG-1, PKG-2, TOOL-5와 0.1.9의 FFI-13이 아직 완료되지 않았다. 2026-12-28에 [RFC-0031 구현](schedule-0.1.9.md)을 0.1.9에 배정하면서 0.1.9에서 0.1.10으로 옮겼다.
