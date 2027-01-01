# 마일스톤: 0.1.x

0.1 계열 patch 릴리스의 범위와 완료 조건을 모은다. 주별 실행 내용은 각 patch의 일정 문서에, 실제 검증 결과는 릴리스 보고서에 둔다.

## Patch별 작업

### 0.1.0 — 첫 정식 버전

- [x] 언어, 네이티브·WASM·GPU 실행, 표준 라이브러리와 AI 도구의 첫 정식 범위를 배포했다.
- [x] Week 1–84 작업과 원래의 완료 기준·검증 기록을 [통합 주간 일정](schedule-0.1.0.md)에 보존했다.
- **개발 단계:**

  | 주차 | 범위 |
  | --- | --- |
  | 1–12 | 워크스페이스, 진단·프론트엔드, JIT·MCP 기반과 alpha 릴리스 |
  | 13–30 | 타입·제네릭·MVS·Perceus, 네이티브 실행, MLIR/LLVM과 패키지 관리 |
  | 31–48 | 성능, MCP/LSP, WASM, FFI, GPU/HAL과 beta 릴리스 |
  | 49–70 | 표준 라이브러리, 언어·메모리·동시성 보완, 변환기와 품질 감사 |
  | 71–79 | 외부 평가, 동결 준비, 풀 ID와 공통 Value Layout |
  | 80–84 | 공통 레이아웃, 교차 백엔드 검증, Feature Freeze와 RC 준비 |

  전체 기록은 [v0.1.0 통합 주간 일정](schedule-0.1.0.md)에 있다.

- **릴리스 점검:** Week 6 `alpha.1`, Week 12 `alpha.2`, Week 22 `alpha.3`, Week 32 `beta.1`, Week 40 `beta.2`, Week 48 `beta.3`, Week 60 `beta.4`를 배포했다. Week 84의 `v0.1.0-rc.1`은 필수 게이트 미완료로 발행하지 않았고, 최종 `v0.1.0`은 2026-12-14에 배포했다.
- **남은 검증 기록:** Week 80의 LLVM 오브젝트 실행과 Cranelift 비교, Week 82의 LLVM 교차 실행과 peak-memory, Week 83의 LLVM·데모·플랫폼·API 커버리지·AI 검증은 완료되지 않아 Feature Freeze와 RC 게이트를 통과 처리하지 않았다. 자세한 판정은 [Week 83 게이트](../reports/release-validation/v0.1.0-week83-rc-gate.md), [Week 84 배포 준비](../reports/release-validation/v0.1.0-week84-rc-release-readiness.md)와 각 주차 기록에 남아 있다.
- 근거: [통합 일정](schedule-0.1.0.md), [릴리스 문서](releases/v0.1.0.md), [Week 83 게이트](../reports/release-validation/v0.1.0-week83-rc-gate.md), [Week 84 배포 준비](../reports/release-validation/v0.1.0-week84-rc-release-readiness.md).

### 0.1.1 — 언어 기능과 LLVM Release

- [x] 일급 함수, 제네릭 추론, 네이티브 의존성, C FFI와 LLVM Release를 통합하고 릴리스 게이트를 통과한다.
- 근거: [복원한 주간 일정](schedule-0.1.1.md), [릴리스 문서](releases/v0.1.1.md), [릴리스 게이트](../reports/release-validation/v0.1.1-release-gate.md).

### 0.1.2 — 정확성

- [x] CLI 명령 간 진단을 일치시키고, WASM 계약 검사와 모든 정수 타입의 오버플로 동작을 지원 백엔드에서 검증한다.
- [x] `u64`를 소유권 CFG 경로에 통합하고 트리 방출기를 제거한 뒤 엄격 할당 감사를 통과한다.
- [x] 릴리스 후보 게이트와 배포를 완료했다([0.1.2 릴리스](releases/v0.1.2.md)).
- 근거: [주간 일정](schedule-0.1.2.md), [릴리스 문서](releases/v0.1.2.md), [릴리스 게이트](../reports/release-validation/v0.1.2-release-gate.md).

### 0.1.3 — 실행 성능

- [x] 문자열 연결·순회, 중첩 리스트 읽기, 맵 읽기와 정렬의 병목을 측정하고 개선한다. 릴리스 간 언어 기능 벤치마크 비교를 추가한다.
- [x] Windows x86_64 패키지 스모크, 원격 CI 및 태그 검증 결과를 일정에 기록한다.
- [x] Linux x86-64·macOS 패키지 스모크를 확인했다([0.1.3 릴리스](releases/v0.1.3.md)).
- [ ] ARM64·RISC-V 패키지 스모크를 확인한다.
- 근거: [주간 일정](schedule-0.1.3.md), [릴리스 문서](releases/v0.1.3.md), [W7 검증 보고서](../reports/release-validation/0.1.3-w7-release-candidate.md).

### 0.1.4 — 기본 기능

- [ ] LANG-1, LANG-3~6: 맵 조작과 순회, 리스트 조작, 수학 함수, 범위 반복과 컴파일 타임 Attribute의 범위 및 규칙을 확정하고 구현한다. LANG-6 중 구조적 동등 비교는 0.1.7로 옮겼다.
- [ ] LANG-7의 공통 값 계약, 런타임과 Cranelift 연결(w2~w3)을 마친다. 공통 Map 구현과 LLVM 통합은 0.1.5에서 진행한다.
- [ ] 0.1.4는 v0.1.3 대비 Map 삽입·조회 성능이 저하된 상태(정수 키 +70~74%, 문자열 키 +24~42%)를 알려진 문제로 명시하고, 해소는 0.1.5에서 한다.
- LANG-2 (`break`·`continue`)는 이 버전에서 구현하지 않았고 [ADR-0032](../adr/0032-sequential-collection-operations.md)에 따라 계속 보류한다.
- 근거: [주간 일정](schedule-0.1.4.md), [RFC-0008](../rfcs/0008-generic-map-value-storage.md), [ADR-0018](../adr/0018-generic-map-value-storage.md), [Map 값 저장 설계](../design/memory/generic-map-value-storage.md), [RFC-0017](../rfcs/0017-functional-iteration-and-early-termination.md).

### 0.1.5 — 공통 Map 구현

- [x] LANG-7 범용 맵 저장을 공통 값·소유권·ABI 계약에 맞춰 구현하고 복합 값, 다중 워드 값, LLVM 혼합 실행, 메모리 안전성과 성능을 Windows·Linux에서 검증한다.
- [x] 0.1.4에서 v0.1.3 대비 느려진 Map 삽입·조회 성능을 회복한다.
- **배포:** 태그를 만들지 않고 변경을 0.1.6에 포함해 배포했다([0.1.5 릴리스](releases/v0.1.5.md)).
- 근거: [주간 일정](schedule-0.1.5.md), [릴리스 문서](releases/v0.1.5.md), [릴리스 게이트](../reports/release-validation/v0.1.5-release-gate.md), [RFC-0008](../rfcs/0008-generic-map-value-storage.md), [범용 Map 값 저장 설계](../design/memory/generic-map-value-storage.md), [LANG-7](#작업-정의-및-완료-조건).

### 0.1.6 — 정확성·안정성 정비와 값 저장·해제 단일화

- [x] LLVM 좁은 정수 튜플 필드 오독, 중첩 상자 리스트(`[[(i64, str)]]`, `[[i64?]]`) 해제 불가, `callback.rs` 트랩 정보 누적, 왼쪽 `none`·`Result` 동등 비교 결함, `u64` 변환 명세·구현, 크기 0 필드 덮어쓰기와 고정(`ffi.pin`) 객체 해제·FBIP·COW·리스트 누수를 수정한다.
- [x] [RFC-0023](../rfcs/0023-pool-id-identity-stability-and-generation-exhaustion.md)의 `Pool`/`Id` generation 소진 slot 폐기와 `E3026` 트랩을 구현하고 검증한다.
- [x] [RFC-0025](../rfcs/0025-unified-value-storage-and-release.md)를 검토·승인하고 공통 `ReleasePlan`, `Pool`/`Closure` `ValueDescriptorV1` 이관, 다중 워드 `Tuple`/`Enum` 상자, 스코프 한정 타입 프런트엔드 진단을 구현한다.
- [x] Linux (`x86_64-unknown-linux-gnu`) 통합 게이트 및 배포 아카이브 스모크를 통과한다.
- [x] Windows (`x86_64-pc-windows-msvc`) 통합 게이트 및 배포 아카이브 스모크를 통과한다.
- [ ] ARM64 Linux (`aarch64-unknown-linux-gnu`) 배포 아카이브 스모크를 확인한다.
- [ ] RISC-V Linux (`riscv64gc-unknown-linux-gnu`) 배포 아카이브 스모크를 확인한다.
- [x] macOS (`aarch64-apple-darwin`) 통합 검증 및 배포 아카이브 스모크를 확인했다([0.1.6 릴리스](releases/v0.1.6.md)).
- [x] 태그 커밋의 원격 CI 전체 작업, VS Code VSIX 패키징 및 `v0.1.6` 태그 발행을 확인했다([0.1.6 릴리스](releases/v0.1.6.md)).
- 근거: [주간 일정](schedule-0.1.6.md), [릴리스 문서](releases/v0.1.6.md), [릴리스 게이트](../reports/release-validation/v0.1.6-release-gate.md), [RFC-0023](../rfcs/0023-pool-id-identity-stability-and-generation-exhaustion.md), [RFC-0025](../rfcs/0025-unified-value-storage-and-release.md), [기술 부채](technical-debt.md), [Hotfix 목록](../hotfix/README.md).

### 0.1.7 — WASM과 LLVM 지원

- [x] LANG-6 구조적 동등 비교 (Linux `x86_64-unknown-linux-gnu`): [RFC-0019](../rfcs/0019-structural-value-comparison.md)의 비교를 모든 backend에서 구현하고 소유권 계측, Pool/Id·COW 행렬, Nightly ASAN·LSan과 `0.1.6` 대비 성능·최대 메모리 기준선을 Linux에서 검증했다([0.1.7-w6 검증 보고서](../reports/release-validation/0.1.7-w6-structural-equality.md)). Windows에서도 회귀와 성능을 검증했다([Windows 검증 보고서](../reports/release-validation/0.1.7-w6-structural-equality-windows.md)). 0.1.4-w7에서 옮겼다.
- [x] LANG-6 타 플랫폼(Windows·macOS·ARM64/RISC-V Linux) 검증을 원격 CI에서 완료했다([0.1.7 릴리스](releases/v0.1.7.md)).
- [x] `WASM-1` 1단계(`0.1.7-w10`): WASM의 `?`, `defer`, 같은 모듈의 전역·지역 `const`(비유한 실수·가리기 포함), 트레이트 메서드(`mut self`·다중 바운드·제네릭 `impl`) 및 네이티브 `str` 메서드 전체(`pad_left`/`pad_right`/`parse_int`/`parse_float` 포함)를 구현하고 Wasmtime·네이티브 일치를 검증했다([WASM 설계](../design/codegen/wasm.md), [`wasm_cli_e2e.rs`](../../crates/avocet-cli/tests/wasm_cli_e2e.rs)).
- [x] `WASM-1` 2단계(`0.1.7-w11`): WASM 공통 메모리 관리(할당·해제·재사용)와 선형 메모리 맵(Map 순회·Map 동등 비교 포함)을 구현하고 Wasmtime에서 네이티브 일치를 검증했다([WASM 설계](../design/codegen/wasm.md#wasm-map), [측정](../reports/benchmarks/0.1.7-w11-wasm-memory-and-map.md)).
- [x] `check`의 타깃 지정(`TOOL-4`): `avocet check --target <TRIPLE>`(WASM 사전 `E4017` 진단 및 네이티브 교차 타깃 `[native.<platform>]` 선택)을 구현하고 검증했다([`cli_check_target_e2e.rs`](../../crates/avocet-cli/tests/cli_check_target_e2e.rs)).
- [x] `LLVM-1` 1단계(`0.1.7-w8`): 동기 실행 픽스처(`tests/ui/pass` 동기 폴백 10건 0건화)와 Map 계약식·빌린 투영·`std.json`·`std.time`의 실제 LLVM 하강을 구현하고 Nightly ASAN·LSan으로 검증했다([LLVM 설계](../design/codegen/llvm.md)).
- [x] `LLVM-1` 2단계(`0.1.7-w9`): `async` 코루틴·`task.scope` LLVM 하강(`tests/ui/pass` 실행 픽스처 8개 전체 폴백 0건)과 호스트 `--release` 기본 fail-closed 정책(`--allow-cranelift-fallback`)을 구현하고 Nightly ASAN·LSan(38/38 LLVM)으로 검증했다([ADR-0026](../adr/0026-strict-llvm-release-policy-and-async-lowering.md), [LLVM 설계](../design/codegen/llvm.md)).
- [x] `0.1.7` 원격 CI 전체 게이트와 배포 아카이브 스모크를 통과했다([0.1.7 릴리스](releases/v0.1.7.md)).
- 근거: [LANG-6·WASM-1·TOOL-4·LLVM-1](#작업-정의-및-완료-조건), [주간 일정](schedule-0.1.7.md), [구조적 동등 비교 lowering 설계](../design/frontend/structural-equality-lowering.md), [0.1.7-w6 검증 보고서](../reports/release-validation/0.1.7-w6-structural-equality.md).

### 0.1.8 — 빌드와 배포 도구

- [x] Windows 네이티브 빌드의 `rustc` 버전 의존성을 [제거했다](schedule-0.1.8.md#018-w11--rust-없는-windows-네이티브-빌드-tool-5)(`TOOL-5`).
- [x] 사용하지 않는 런타임의 링크 제외와 링크 시간 단축을 [측정했다](../reports/benchmarks/0.1.8-w12-native-link.md)(`TOOL-1`, `TOOL-2`).
- [ ] 일반 CI에서 배포 패키지 스모크를 검증한다(`TOOL-3`).
- [ ] [RFC-0024](../rfcs/0024-package-resolution-and-update.md)의 lock 기반 의존성 해석 및 업데이트 정책을 구현한다. journal 복구, 프로세스 간 snapshot 수명, Git 보안, Windows lock/원자 교체를 먼저 검증하고 CLI 모드·선택 업데이트·LSP/MCP 제한 분석을 완성한다.
- [ ] resolver, CLI, compiler, test runner, doc, LSP, MCP가 같은 잠금 그래프와 immutable source snapshot 계약을 사용하며 변경·실패 경계 회귀를 통과한다.
- [x] Git 의존성이 있는 패키지에서 [오프라인 잠금 체크섬 결함](../hotfix/completed/2026-12-27-offline-git-lock-checksum.md)을 고친다(`PKG-1`).
- [x] LSP/MCP가 lock 누락·오래됨·cache miss의 원인을 구분해 진단한다(`PKG-4`).
- [ ] [RFC-0032](../rfcs/0032-tag-based-git-dependencies.md)에 따라 Git 의존성을 버전 태그로 고르고, 패키지 캐시를 스냅샷 하나로 줄인다(`PKG-11`).
- [x] [RFC-0029](../rfcs/0029-native-build-support.md)의 1단계를 구현해 패키지의 C 소스를 공유 라이브러리로 빌드한다(`PKG-6`~`PKG-10`). Windows MSVC와 Linux GNU 호스트가 범위이며, 정적 라이브러리, macOS와 크로스 컴파일은 포함하지 않는다.
- [x] 같은 방식으로 C++ 소스를 [빌드한다](../adr/0035-cpp-in-native-builds.md)(`PKG-12`).
- [x] 개발 트리의 링커가 빌드 프로필로 런타임을 고른다(`TOOL-1`·`TOOL-2` 측정의 선행 작업).
- [x] [RFC-0030](../rfcs/0030-contract-clause-calls.md)에 따라 계약식에서 순수한 내장 연산과 부작용 없는 함수의 호출을 [지원한다](../hotfix/completed/2026-12-26-contract-clause-calls.md).
- [x] [RFC-0028](../rfcs/0028-struct-field-visibility.md)에 따라 다른 모듈의 비공개 구조체 필드 접근을 [거부한다](../design/frontend/struct-field-visibility.md).
- [x] [RFC-0017](../rfcs/0017-functional-iteration-and-early-termination.md)에서 정한 리스트 연산의 평가 순서와 조기 종료 계약을 모든 백엔드의 [회귀 테스트](../../crates/avocet-cli/tests/language_list_evaluation_e2e.rs)로 검증한다(`LANG-8`).
- [x] 같은 RFC에 따라 인라인 클로저의 `return`을 클로저 값과 같게 [지원한다](../../crates/avocet-cli/tests/language_closure_return_e2e.rs)(`LANG-9`).
- 작업 순서: TOOL-5 → TOOL-1·TOOL-2 → TOOL-3 → 릴리스 검증. PKG-11과 PKG-6은 TOOL-5를 기다리지 않는다. PKG-7은 TOOL-5의 도구 탐색 모듈을 확장한다.
- PKG-6~9와 PKG-11은 함께 배포한다. PKG-11만 배포하면 스냅샷 안에서 C 라이브러리를 만들던 패키지를 쓸 수 없고, 캐시 검증과 원자적 게시 없이 네이티브 빌드를 먼저 활성화하지 않는다.
- 근거: [TOOL-1~3·TOOL-5·PKG-1~12·LANG-8·LANG-9](#작업-정의-및-완료-조건), [ADR-0027](../adr/0027-declarative-native-builds.md), [ADR-0035](../adr/0035-cpp-in-native-builds.md), [ADR-0034](../adr/0034-tag-based-git-dependencies.md).
- 구현 계획과 검증 기준: [0.1.8 일정](schedule-0.1.8.md), [패키지 관리자 설계](../design/tooling/package-manager.md), [네이티브 빌드 설계](../design/tooling/native-build.md).

### 0.1.9 — 패키지 C 커널의 텐서 접근

[RFC-0031](../rfcs/0031-native-tensor-abi.md)의 1단계를 구현한다. 네이티브 백엔드의 CPU 텐서가 범위이며, 함수 테이블과 `parallel_for`, CUDA 텐서는 포함하지 않는다.

[RFC-0026](../rfcs/0026-avocet-stdlib-and-builtin-bindings.md)의 1단계도 구현해 `stdlib/std/`의 선언을 표준 라이브러리 함수와 타입의 원본으로 만든다. Avocet 본문 컴파일(2단계)과 기존 함수의 이전(3단계)은 포함하지 않으며, 1단계의 검증이 끝난 뒤 따로 정한다.

- [ ] FFI-10: C 호출의 읽기 인자가 같은 호출의 `mut` 갱신을 보는 결함을 고친다.
- [ ] FFI-11: 런타임에 텐서의 읽기·쓰기 대여를 구현한다.
- [ ] FFI-12: `tensor.zeros`와 `is_exported`를 추가한다.
- [ ] FFI-13: `DLTensor` 매개변수를 투영하고 툴체인 헤더를 배포한다.
- [ ] FFI-14: 공통 MIR과 두 네이티브 백엔드에 대여를 통합한다.
- [ ] FFI-15: Windows와 Linux에서 별도로 빌드한 C 라이브러리와 `ml` 패키지의 실제 커널로 검증한다.
- [ ] STD-2: 공개 API의 선언과 실제 동작의 차이를 조사하고 호환성을 결정한다.
- [ ] STD-3: `extern fn`과 `extern struct` 선언을 내장 구현에 연결하고 불일치를 CI에서 거부한다.
- [ ] STD-4: 연결된 함수의 계약을 모든 백엔드에서 검사한다.
- [ ] STD-5: 중복 정의와 선언 없는 노출을 없애고 문서, LSP, MCP가 같은 선언을 쓰게 한다.
- [x] LLVM Release가 [C 구조체 포인터의 필드 읽기](../hotfix/completed/2026-12-28-llvm-c-struct-field-read.md)를 지원한다.
- [x] LLVM Release가 [재귀 `enum`](../hotfix/completed/2026-12-28-llvm-recursive-enum.md)을 지원한다.
- [x] [`std.par` 커널의 함수 호출과 부동소수점 `min`·`max`](../hotfix/completed/2026-12-28-par-kernel-calls.md)가 빌드되고, 지원하지 않는 호출은 `check`가 진단한다.
- 선행 조건:
  - STD-2~5: RFC-0026의 승인. STD-2의 조사는 승인을 기다리지 않는다. FFI-10~15와는 독립적이다.
  - FFI-11~15: RFC-0031의 승인. FFI-10과 헤더 결함의 수정은 승인을 기다리지 않는다.
  - FFI-13의 헤더 배포: [헤더 조건부 컴파일 결함](../hotfix/completed/2026-12-28-c-header-conditionals.md)의 수정과 0.1.8의 TOOL-3.
  - FFI-15의 Windows 배포 패키지 검증: 0.1.8의 TOOL-5.
- 근거: [FFI-10~15·STD-2~5](#작업-정의-및-완료-조건), [주간 일정](schedule-0.1.9.md), [FFI 설계](../design/runtime/ffi.md).

## 공통 완료 조건

- 변경이 언어 의미론에 영향을 주면 영문·한국어 명세와 관련 설계를 함께 갱신한다.
- 각 patch 작업의 완료 근거를 테스트 또는 측정 보고서에 연결한다. 성능 목표나 릴리스 게이트가 남으면 완료로 처리하지 않는다.
- `python tools/check-docs.py`와 [공통 릴리스 기준](../quality/release-criteria.md)을 통과한다.

## 작업 정의 및 완료 조건

다음 작업 정의는 이전 개선 계획에서 옮겼다. 성능 배율은 측정으로 판정하며 설계 단계에서 달성 가능성을 확인한다.

| ID | Patch | 작업 및 완료 조건 |
| --- | --- | --- |
| COR-1~6 | 0.1.2 | WASM 계약, CLI 진단, 소유권 CFG와 정수 오버플로가 명세대로 동작하고 JIT·Debug·LLVM Release·WASM 검증에 근거가 있다. |
| PERF-1 | 0.1.3 | 단독 소유 문자열 연결 시간이 입력 크기에 비례하고 Rust 대비 3배 이내다. |
| PERF-3 | 0.1.3 | LLVM 중첩 리스트 안쪽 반복문에 런타임 호출이 없고 Rust 대비 2배 이내다. |
| PERF-4 | 0.1.3 | 문자열 순회가 임시 리스트를 만들지 않고 Rust 대비 5배 이내다. |
| PERF-5 | 0.1.3 | 맵 읽기 벤치마크의 모든 함수가 LLVM을 사용한다. |
| PERF-6 | 0.1.3 | `sort_bench`가 C의 90% 이상, `record_sort`가 Rust의 2배 이내다. 미달은 기술 부채에 남긴다. |
| PERF-7 | 0.1.3 | 릴리스 간 언어 기능 벤치마크를 같은 절차로 비교한다. |
| LANG-1 | 0.1.4 | 맵 포함 확인·안전 조회·삭제·키 목록·순회를 추가한다. 순서, 순회 중 변경, 없는 키의 결과를 정한다. |
| LANG-2 | 보류 | `break`·`continue` 도입을 보류한다. 이유는 우선순위와 구현·검증 비용이며, 다시 검토할 조건은 [ADR-0032](../adr/0032-sequential-collection-operations.md)에 있다. |
| LANG-3 | 0.1.4 | 리스트 `pop`, `insert`, `remove`, `clear`를 추가하고 빈 리스트와 범위 초과 결과를 정한다. |
| LANG-4 | 0.1.4 | 수학 연산자와 메서드를 추가하고 우선순위, 결합 방향, 지원 타입과 시프트 범위를 정한다. |
| LANG-5 | 0.1.4 | 정수 범위 반복과 `enumerate`의 범위 및 동작을 정한다. |
| LANG-6 | 0.1.4, 0.1.7 | 선언 Attribute(`@inline`, `@deprecated`, `@experimental`)는 0.1.4, 구조적 동등 비교는 0.1.7에 추가한다. Attribute의 적용 대상·인자·진단은 [RFC-0020](../rfcs/0020-language-attributes.md)이 정하며 조건부 컴파일은 제외한다. 구조적 동등 비교는 [RFC-0019](../rfcs/0019-structural-value-comparison.md)의 Verification, 실제 LLVM 선택과 WASM 지원 범위를 검증한다. |
| LANG-7 | 0.1.5 | 범용 맵 저장을 구현한다. RFC-0008 검증 행렬, 실제 LLVM 혼합 실행과 엄격 할당 감사를 통과한다. |
| LANG-8 | 0.1.8 | 리스트 연산이 [RFC-0017](../rfcs/0017-functional-iteration-and-early-termination.md#verification)의 평가 계약을 지키는지 JIT·Debug·LLVM Release·WASM 회귀 테스트로 검증한다. 인라인 클로저의 `mut` 변수 변경과 [`await`](../../crates/avocet-cli/tests/async_inline_closure_await_e2e.rs)(검증 완료)를 포함한다. |
| LANG-9 | 0.1.8 | 인라인 클로저의 `return`이 [클로저의 현재 호출만 끝낸다](../rfcs/0017-functional-iteration-and-early-termination.md#클로저의-return). 인라인 클로저의 `?`는 `E4015`를 유지한다. 클로저 값과 결과가 같고 모든 백엔드에서 `defer`와 소유권 정리를 검증한다. 영문·한국어 명세의 `E4015` 규칙을 함께 고친다. |
| TOOL-1 | 0.1.8 | `println`만 사용하는 실행 파일이 1 MB 이하가 되도록 미사용 런타임을 제외한다. |
| TOOL-2 | 0.1.8 | 작은 파일의 Debug 빌드 링크 시간이 150 ms 이하가 되도록 개선한다. |
| TOOL-3 | 0.1.8 | 일반 CI에서 배포 패키지 스모크 검사를 수행한다. |
| TOOL-5 | 0.1.8 | Rust가 없거나 다른 `rustc` 버전이어도 Windows 패키지로 네이티브 빌드가 된다. |
| PKG-1 | 0.1.8 | RFC-0024의 잠금 파일 기반 공통 resolver와 일반 CLI lock 조정 계약을 구현한다. 잠금 파일 형식과 Git 참조는 `PKG-11`을 따른다. 유효한 잠금 SHA를 빌드 중 최신화하지 않고 `--locked`, `--offline`, `--frozen`의 조합과 실패를 회귀 검증한다. Git 의존성이 있어도 `--frozen`이 유효한 lockfile을 받아들이고 `--offline`이 체크섬을 바꾸지 않는다. |
| PKG-2 | 0.1.8 | Git source digest와 실제 immutable snapshot을 각각 검증한다. 프로세스 간 workspace lock, journal 영속성, 원자 교체 및 강제 종료 복구가 기존 또는 새 lock pair를 보존하고, 사용 중 snapshot은 변경·삭제되지 않는다. |
| PKG-3 | 0.1.8 | 전체·선택 업데이트가 최소 변경 규칙, 동일 저장소/ref 후보 SHA 고정, dry-run 불변 및 명확한 업데이트 결과 보고를 만족한다. `pkg add/remove/tree`의 정상 오류와 중단 복구를 검증한다. |
| PKG-4 | 0.1.8 | LSP/MCP는 lock/cache만 읽으며 lock 누락·오래됨·cache miss에서 미확정 외부 의존성을 선택하지 않고 제한 분석 및 진단을 제공한다. 진단은 세 원인을 구분하고 해결 명령을 안내한다. |
| PKG-5 | 0.1.8 | Git transport/config/helper/filter/hook/submodule/LFS/symlink/credential 정책과 Windows lock·원자 파일 교체를 정상·경계·실패 회귀로 검증한다. |
| FFI-10 | 0.1.9 | 같은 변수를 `mut`과 읽기 인자로 넘긴 C 호출에서 읽기 인자가 이전 값을 유지하고, 겹치지 않는 호출에는 복사가 늘지 않는다. |
| FFI-11 | 0.1.9 | 단독 소유한 저장소는 할당 없이 제자리에서 쓰고, 공유하거나 DLPack으로 가져온 저장소는 복사한다. 대여 중에는 저장소가 해제되거나 넘어가지 않는다. |
| FFI-12 | 0.1.9 | `zeros`가 리스트를 할당하지 않고 텐서를 만들며 잘못된 형상은 `Err`를 반환한다. `is_exported`는 모든 별칭에서 넘긴 상태를 반환한다. |
| FFI-13 | 0.1.9 | `check`가 올바른 텐서 인자를 받고 잘못된 배치와 `mut` 인자를 진단한다. 헤더의 조건부 컴파일을 평가해 `dlpack.h`를 C와 같게 읽는다. 배포 패키지에서 헤더를 추가 옵션 없이 찾는다. |
| FFI-14 | 0.1.9 | JIT, Debug, LLVM Release가 같은 결과를 내고, 넘길 수 없는 텐서는 C를 호출하기 전에 `E3027`로 트랩한다. |
| FFI-15 | 0.1.9 | RFC-0031의 1단계 검증 표를 두 플랫폼에서 통과하고, 실제 커널의 결과와 시간을 보고서에 남긴다. 배포 패키지로도 빌드하고 실행한다. |
| STD-2 | 0.1.9 | 공개 API, 계약, 타깃, 내장 생성 경로마다 선언과 실제 동작의 차이와 호환성 결정을 기록한다. |
| STD-3 | 0.1.9 | 모든 `extern fn`과 `extern struct`가 내장 구현에 연결된다. 구현 누락, ABI와 필드 배치의 불일치, 선언 없는 공개 내장 함수가 CI에서 실패한다. |
| STD-4 | 0.1.9 | 계약이 있는 내장 함수의 위반이 지원하는 모든 백엔드에서 `E3012` 또는 `E3013`으로 트랩하고, 소유권과 비동기 취소의 회귀를 통과한다. |
| STD-5 | 0.1.9 | [RFC-0026의 1단계 검증](../rfcs/0026-avocet-stdlib-and-builtin-bindings.md#verification)과 [성능 기준](../rfcs/0026-avocet-stdlib-and-builtin-bindings.md#성능)을 통과한다. 승인한 동작 변경을 제외하고 기존 공개 API의 결과가 같다. |
| PKG-6 | 0.1.8 | 유효한 선언은 직렬화 왕복에서 유지되고, 잘못된 키·경로·이름과 미지원 `static`은 오류가 된다. 선언이 없는 기존 매니페스트의 fingerprint는 바뀌지 않는다. `check`, `doc`, LSP, MCP는 컴파일러를 실행하지 않는다. |
| PKG-7 | 0.1.8 | 일반 PowerShell, `cmd`, Git Bash와 Linux 셸에서 추가 환경 설정 없이 C 공유 라이브러리를 만든다. 불완전한 SDK를 건너뛰고, Windows DLL은 Debug와 Release 모두 `/MD`를 쓰며, 도구 누락과 미지원 대상은 정해진 오류를 낸다. |
| PKG-8 | 0.1.8 | 입력이 같으면 컴파일러를 실행하지 않고, 소스·헤더·옵션·도구가 바뀌면 다시 빌드한다. 동시 빌드, 강제 종료, 산출물 손상 회귀를 통과하고 Git 스냅샷은 변하지 않는다. |
| PKG-9 | 0.1.8 | Git·path 패키지의 `build`·`run`·`test`가 Cranelift와 LLVM에서 같은 결과를 낸다. 라이브러리 패키지의 `build`도 C 오류를 보고하고, C 변경이 작업 공간 캐시에 반영되며, 기존 `[native]` 회귀를 통과한다. |
| PKG-10 | 0.1.8 | `terminal` 자체의 `build`·`test`와 `todo` 앱의 `build`·`run`·`test`가 두 플랫폼에서 수동 빌드 단계 없이 성공하고, 결과와 빌드 시간을 보고서에 남긴다. |
| PKG-11 | 0.1.8 | Git 의존성은 버전 태그만 허용하고 lock v3에 태그와 커밋을 기록한다. 빌드는 잠긴 커밋만 쓰고, 옮겨진 태그는 이름을 지정한 update로만 받아들인다. 스냅샷 변조를 온라인과 오프라인에서 모두 찾고, 사용 중인 스냅샷은 교체하지 않는다. [RFC-0032의 Verification](../rfcs/0032-tag-based-git-dependencies.md#verification)을 통과한다. |
| PKG-12 | 0.1.8 | C++ 소스와 C 소스를 섞은 패키지의 `build`·`run`·`test`가 Cranelift와 LLVM에서 같은 결과를 낸다. C++17과 C++20을 구분하고, 공유 C++ 런타임을 쓰며, 언어와 맞지 않는 선언은 오류가 된다. C++ 항목이 없으면 C++ 컴파일러를 찾지 않는다. |
| WASM-1 | 0.1.7 | 외부 시스템을 사용하지 않는 지원 픽스처가 WASM에서도 네이티브와 같은 결과를 낸다. |
| TOOL-4 | 0.1.7 | `check`가 WASI 미지원 기능을 빌드 전에 진단한다. |
| LLVM-1 | 0.1.7 | 실행 픽스처의 Cranelift 자동 전환이 0건이 되도록 남은 LLVM 하강과 정책을 검증한다. |

## 상태

배포한 버전은 0.1.1(2026-12-16), 0.1.2(2026-12-18), 0.1.3(2026-12-21), 0.1.6(2026-12-25), 0.1.7(2026-12-27)이다. 0.1.4는 태그만 있고 0.1.5는 태그도 없으며, 두 버전의 변경은 0.1.6에 포함해 배포했다. 0.1.8 이후 항목은 계획이며 각 patch 착수 전에 범위와 완료 조건을 다시 확인한다.
