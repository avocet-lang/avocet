# Hotfix 계획

hotfix 계획은 이슈별 작업의 범위, 근거, 구현 순서와 완료 조건을 기록한다. 백로그에서 옮긴 기능·성능·검증 과제는 초안이며 일정 배정을 뜻하지 않는다. 구현 설계 자체를 새로 정의하지 말고, 필요한 명세·설계 문서를 확인해 링크한다.

## 계획 파일 작성

1. [`template.md`](template.md)를 복사한다.
2. 파일 이름은 `YYYY-MM-DD-<주제>.md`로 정하고, 주제는 소문자와 하이픈으로 쓴다.
3. 재현 절차와 현재 결과를 기록하고, 예상 결과 및 원인 판단의 근거를 구분한다.
4. 변경 대상과 필요한 명세·설계·테스트를 식별하고, 작고 검증 가능한 구현 단계로 나눈다.
5. 관련 백엔드와 회귀 범위를 포함한 완료 조건을 적는다. 아직 확인하지 않은 결과를 완료로 표시하지 않는다.
6. hotfix가 끝나면 실제 변경과 검증 결과를 계획에 반영하고 문서를 `completed/`로 옮긴다. 장기 작업은 해당 마일스톤이나 백로그로 옮긴다.

완료된 계획은 [완료 hotfix 목록](completed/README.md)에서 찾는다.

## 계획 목록

위에서부터 하나씩 진행한다. 순서는 피해의 크기(메모리 안전성, 올바른 프로그램의 거부, 검증 신뢰성, 백엔드 차이, 성능, 새 기능)로 정하고, 같은 등급에서는 선행 관계를 따른다. 등급은 작업 순서만 나타내며 일정 배정이나 설계 승인을 뜻하지 않는다.

| 순서 | 등급 | 계획 | 범위 | 상태 |
| --- | --- | --- | --- | --- |
| 10a | P0 | [`use c`가 헤더의 조건부 컴파일을 무시함](2026-12-28-c-header-conditionals.md) | 다른 플랫폼의 구조체 배치로 잘못된 주소를 읽고, `dlpack.h` 뒤의 함수를 찾지 못함. 0.1.9-w1에 배정 | 초안 |
| 11d | P1 | [계약식의 단축 평가와 부호 없는 비교 오류](2026-12-27-contract-condition-semantics.md) | LLVM Release와 WASM에서 위반을 놓치거나 올바른 계약에서 트랩 | 구현 완료, 회귀 대기 |
| 11e | P1 | [계약식의 함수·메서드 호출이 빌드에서 실패함](2026-12-26-contract-clause-calls.md) | `check`를 통과한 `requires`·`ensures`의 빌드 실패. 선행 조건: 백로그의 결정 | 초안 |
| 11j | P1 | [긴 클로저 사슬을 해제할 때 스택이 넘침](2026-12-27-closure-chain-release-recursion.md) | 네이티브 런타임의 클로저 해제가 재귀해 올바른 프로그램이 비정상 종료 | 초안 |
| 11l | P1 | [LLVM Release가 고정된 리스트의 버퍼를 덮어씀](2026-12-27-llvm-pinned-list-writes.md) | `ffi.pin` 중에 원소를 바꾸면 C가 보관한 값이 바뀜 | 구현 완료, 회귀 대기 |
| 11m | P1 | [서로를 가져오는 파일을 검사하면 MCP 서버가 종료됨](2026-12-27-mcp-cyclic-import-panic.md) | 순환 가져오기에서 MCP는 패닉, LSP는 다른 진단. CLI는 `E4002`로 거부 | 초안 |
| 11n | P1 | [오프라인 해석이 Git 의존성의 잠금 체크섬을 지움](2026-12-27-offline-git-lock-checksum.md) | `--frozen`이 유효한 lockfile을 거부하고 `--offline`이 체크섬을 빈 값으로 덮어씀. 0.1.8-w10에 배정 | 초안 |
| 11o | P1 | [로컬 Git 저장소를 복사하는 동안 파일이 바뀌면 의존성 해석이 실패함](2026-12-27-local-git-copy-race.md) | 커밋 직후 백그라운드 Git이 파일을 지우면 해석이 간헐적으로 실패. macOS CI에서 발생 | 구현 완료, 회귀 대기 |
| 11p | P1 | [C 호출의 읽기 인자가 `mut` 인자의 갱신을 봄](2026-12-28-ffi-list-argument-aliasing.md) | 같은 리스트를 입력과 출력으로 넘기면 C가 같은 주소를 두 번 받아 결과가 틀림. 0.1.9-w1에 배정 | 초안 |
| 11q | P1 | [`std.par` 커널의 함수 호출과 부동소수점 `min`·`max`가 빌드에서 실패함](2026-12-28-par-kernel-calls.md) | `check`를 통과한 커널의 Debug·Release 빌드 실패. 0.1.9-w5에 배정 | 초안 |
| 11r | P1 | [`avocet fmt`가 항목의 주석을 괄호 밖으로 옮김](2026-12-28-fmt-item-comments.md) | 필드, 인자, 매개변수, 계약 절의 주석이 설명하는 대상에서 떨어짐 | 구현 완료, 회귀 대기 |
| 13a | P2 | [지원 범위가 넓어진 뒤 낡은 회귀 기대값](2026-12-27-outdated-regression-expectations.md) | 전체 회귀 실패 6건의 테스트 갱신 | 구현 완료, 회귀 대기 |
| 13b | P2 | [테스트가 매니페스트 이름을 소문자로 써서 Linux에서 실패함](2026-12-27-test-manifest-name-case.md) | Linux CI에서 항상 실패하는 테스트 2건의 파일 이름 | 구현 완료, 회귀 대기 |
| 14 | P2 | [Windows 신규 실행 파일 실패](2026-12-26-windows-new-exe-failures.md) | 갓 만든 실행 파일의 실행이나 덮어쓰기가 간헐적으로 실패. Windows CI에서도 발생 | 초안 |
| 16 | P2 | [비동기 취소 테스트의 간헐 실패](2026-12-26-async-cancellation-test-flakiness.md) | 검증 | 초안 |
| 19 | P2 | [릴리스 공개 심볼 비교](2026-12-26-release-symbol-comparison.md) | 검증 | 초안 |
| 21 | P3 | [LLVM의 동명 impl 메서드](2026-12-26-llvm-impl-method-names.md) | 동명 메서드 호출의 수신 타입별 소유권과 백엔드 일치 | 구현 완료, 회귀 대기 |
| 22 | P3 | [LLVM의 계약 old 하강](2026-12-26-llvm-old-contracts.md) | 진입 스냅샷, 힙 값 소유권과 네이티브 트랩 일치 | 구현 완료, 회귀 대기 |
| 23 | P3 | [LLVM의 std.par 하강](2026-12-26-llvm-std-par.md) | 인라인 CPU 커널, 융합, 트랩과 소유권 일치 | 구현 완료, 회귀 대기 |
| 24 | P3 | [LLVM의 Python FFI 동적 브리지](2026-12-26-llvm-python-ffi-bridge.md) | `use py`·`py.*`·`py.Object`·`PyError` 하강과 소유권·예외·핀 일치 | 구현 완료, 회귀 대기 |
| 24a | P3 | [LLVM Release가 자신을 담는 enum을 거부함](2026-12-28-llvm-recursive-enum.md) | 직접 또는 구조체를 거쳐 재귀하는 enum의 생성. Debug는 정상. 0.1.9-w4에 배정 | 초안 |
| 24b | P3 | [LLVM Release가 C 구조체 포인터의 필드 읽기를 거부함](2026-12-28-llvm-c-struct-field-read.md) | `ffi.read_field`의 LLVM 하강 누락. Debug는 정상. 0.1.9-w4에 배정 | 초안 |
| 26a | P3 | [WASM 공개 함수가 다른 모듈의 타입을 쓰지 못함](2026-12-26-wit-foreign-types.md) | 진입 모듈 공개 시그니처의 다른 모듈 레코드·enum WIT 방출, 충돌·미지원 진단 일치 | 구현 완료, 회귀 대기 |
| 27 | P3 | [WASM 함수 값](2026-12-26-wasm-function-values.md) | 게스트 함수 값·클로저 호출, 소유권, 공개 WIT 진단 | 구현 완료, 회귀 대기 |
| 27a | P3 | [WASM `build`의 하강 오류에 소스 위치가 없음](2026-12-27-wasm-build-diagnostic-locations.md) | 지원하지 않는 본문에서 `check`와 `build`의 진단·종료 코드가 다름 | 초안 |
| 29 | P3 | [네이티브 맵의 미지원 값](2026-12-26-native-map-unsupported-values.md) | 함수 값의 구체 시그니처 및 WASM 저장 진단 | 구현 완료, 회귀 대기 |
| 30 | P3 | [태스크 스코프를 넘는 옵션 캡처](2026-12-26-task-scope-optional-captures.md) | 컴파일러와 백엔드 | 초안 |
| 31 | P3 | [LLVM 교차 타깃과 오브젝트 방출](2026-12-26-llvm-cross-target-objects.md) | 컴파일러와 백엔드 | 초안 |
| 32 | P4 | [읽기 전용 인라인 호출의 참조 계수](2026-12-26-inline-borrowed-rc.md) | 컴파일러와 백엔드 | 구현 완료, 회귀 대기 |
| 33 | P4 | [Map COW trivial 값 복제](2026-12-26-map-cow-trivial-clone.md) | 성능 최적화 | 구현 완료, 회귀 대기 |
| 34 | P4 | [LLVM Map 빌린 순회](2026-12-26-llvm-map-borrowed-iteration.md) | 성능 최적화 | 구현 완료, 회귀 대기 |
| 34a | P4 | [편집 뒤 LSP hover가 다섯 배 느려짐](2026-12-27-lsp-hover-latency.md) | LSP의 의존성 입력을 반복해서 무효화함 | 구현 완료, 회귀 대기 |
| 34b | P4 | [편집 뒤 MCP 증분 검사가 느려짐](2026-12-27-mcp-incremental-check-latency.md) | 1만 줄 프로젝트의 증분 검사가 5.7 → 7.1ms. 상한 10ms 안 | 초안 |
| 35 | P4 | [Cranelift Map 빌린 투영](2026-12-26-cranelift-map-borrowed-projection.md) | 성능 최적화 | 초안 |
| 36 | P4 | [Map 조회의 Some 상자 할당](2026-12-26-map-option-allocation.md) | 성능 최적화 | 초안 |
| 37 | P4 | [Map 조회 오버헤드](2026-12-26-map-lookup-overhead.md) | 성능 최적화 | 초안 |
| 38 | P4 | [정렬 핫 패스 성능](2026-12-26-sorting-hot-path.md) | 성능 최적화 | 초안 |
| 38a | P4 | [`scale_add`의 SIMD 처리량](2026-12-27-simd-scale-add-throughput.md) | C SIMD의 75% 수준이고 측정이 흔들림 | 초안 |
| 38b | P4 | [레코드 재사용 갱신 성능](2026-12-27-fbip-tree-update-performance.md) | `tree_update`가 C의 76% 수준 | 초안 |
| 38c | P4 | [문자열 캡처 클로저와 enum 풀의 작은 성능 저하](2026-12-27-closure-and-pool-small-slowdowns.md) | Linux `closure_make_str` +5%, Windows `pool_msg` +5% | 초안 |
| 39 | P4 | [Id 그래프 최대 메모리](2026-12-26-id-graph-peak-memory.md) | 검증 | 초안 |
| 40 | P5 | [std.net 바이트 I/O와 UTF-8](2026-12-26-std-net-byte-io.md) | 표준 라이브러리 | 초안 |
| 41 | P5 | [고유 임시 파일](2026-12-26-unique-temp-files.md) | 표준 라이브러리 | 초안 |
| 42 | P5 | [크기 제한 및 청크 I/O](2026-12-26-bounded-io.md) | 표준 라이브러리 | 초안 |
| 43 | P5 | [표준 파일 핸들](2026-12-26-file-handles.md) | 표준 라이브러리 | 초안 |
| 44 | P5 | [HTTP 요청과 응답 값 타입](2026-12-26-http-value-types.md) | 표준 라이브러리 | 초안 |
| 45 | P5 | [HTTP 연결 재사용](2026-12-26-http-connection-reuse.md) | 표준 라이브러리 | 초안 |
| 46 | P5 | [HTTP 서버 단계별 종료](2026-12-26-http-graceful-shutdown.md) | 표준 라이브러리 | 초안 |
| 47 | P5 | [프로세스 스트리밍](2026-12-26-process-streaming.md) | 표준 라이브러리 | 초안 |
| 48 | P5 | [장기 실행 프로세스](2026-12-26-long-running-processes.md) | 표준 라이브러리 | 초안 |
| 49 | P5 | [자식 프로세스 트리 제어](2026-12-26-process-tree-control.md) | 표준 라이브러리 | 초안 |
| 50 | P5 | [JSON 유연한 디코딩](2026-12-26-json-flexible-decoding.md) | 표준 라이브러리 | 초안 |
| 51 | P5 | [DB 타입 있는 바인딩](2026-12-26-db-typed-bindings.md) | 표준 라이브러리 | 초안 |
| 52 | P5 | [타입 별칭](2026-12-26-type-aliases.md) | 언어 | 초안 |
| 53 | P5 | [트레이트 기본 메서드](2026-12-26-trait-default-methods.md) | 언어 | 초안 |
| 54 | P5 | [메서드 참조](2026-12-26-method-references.md) | 언어 | 초안 |
| 55 | P5 | [가변 캡처 클로저](2026-12-26-mutable-closure-captures.md) | 언어 | 초안 |
| 56 | P5 | [트레이트 객체](2026-12-26-trait-objects.md) | 언어 | 초안 |
| 57 | P5 | [운영체제 스크립트 런처](2026-12-26-os-script-launcher.md) | 도구 | 초안 |
| - | 보류 | [List Pool Closure 공통 값 저장](2026-12-26-shared-value-storage.md) | 성능 최적화. 선행 조건: RFC-0025 승인 | 초안 |
| - | 보류 | [WebSocket API 위치와 구현](2026-12-26-websocket-api.md) | 표준 라이브러리. 선행 조건: 표준 라이브러리와 별도 패키지 중 위치 결정 | 초안 |
| - | 보류 | [where 절](2026-12-26-where-clauses.md) | 언어. 선행 조건: 필요성 확인 | 초안 |
| - | 보류 | [원격 패키지 레지스트리](2026-12-26-remote-package-registry.md) | 도구. 선행 조건: 서비스 운영 결정 | 초안 |
| - | 보류 | [CUDA DLPack 왕복 검증](2026-12-26-cuda-dlpack-roundtrip.md) | 검증. 선행 조건: CUDA 러너 | 초안 |
| - | 보류 | [Linux 및 ARM64 CPU 성능 검증](2026-12-26-cpu-performance-linux-arm64.md) | 검증. 선행 조건: Linux·ARM64 장비 | 초안 |
| - | 보류 | [현재 명세 LLM 자가 치유율](2026-12-26-llm-self-healing-remeasurement.md) | 검증. 선행 조건: LLM 호출 비용과 모델 결정 | 초안 |
| - | 보류 | [Homebrew 배포](2026-12-26-homebrew-distribution.md) | 도구. 선행 조건: 배포 계정과 공개 승인 | 초안 |
| - | 보류 | [Cargo 배포](2026-12-26-cargo-distribution.md) | 도구. 선행 조건: 배포 계정과 공개 승인 | 초안 |
| - | 보류 | [WinGet 배포](2026-12-26-winget-distribution.md) | 도구. 선행 조건: 배포 계정과 공개 승인 | 초안 |

| 등급 | 기준 |
| --- | --- |
| P0 | 잘못된 메모리 접근 |
| P1 | 올바른 프로그램의 거부와 계약 불일치 |
| P2 | 검증의 신뢰성 |
| P3 | 백엔드 지원 차이 |
| P4 | 성능 |
| P5 | 새 라이브러리·언어·도구 기능 |
| 보류 | 선행 결정이나 외부 환경 필요 |

hotfix 계획은 [개발 로드맵](../roadmap/README.md)의 버전별 계획을 대체하지 않는다. 공개 의미론이나 내부 설계가 바뀌면 일반 문서 정책에 따라 명세·설계 문서도 함께 갱신한다.
