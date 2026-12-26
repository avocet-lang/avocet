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
| 3 | P1 | [원소와 필드 복합 대입의 네이티브 지원 누락](2026-12-26-element-compound-assignment.md) | 좁은 정수 리스트 원소, 리스트 안의 Record 필드, `%=`·비트·시프트 대입 | 초안 |
| 4 | P1 | [WIT 공개 이름 충돌](2026-12-26-wit-name-collisions.md) | 결함 | 초안 |
| 5 | P1 | [LLVM의 ffi.addr_of 하강](2026-12-26-llvm-ffi-addr-of.md) | C 출력 매개변수의 Release 빌드 | 초안 |
| 6 | P1 | [반복문 레코드의 분기 읽기](2026-12-26-loop-record-branch-reads.md) | 컴파일러와 백엔드 | 초안 |
| 7 | P1 | [복합 대입의 왼쪽 값 평가 시점](2026-12-26-compound-assignment-evaluation.md) | 언어 | 초안 |
| 8 | P1 | [필드와 원소를 가변 인자로 전달](2026-12-26-mutable-place-arguments.md) | 비지역 `mut` 인자의 계약 확정, 코드 생성과 배타성·COW·백엔드 검증 | 초안 |
| 9 | P1 | [네이티브 비동기 프레임의 가변 매개변수와 값 지원](2026-12-26-native-async-frame-support.md) | `async_await.avo`의 가변 매개변수·프레임 값과 중단·재개, 소유권 및 백엔드 검증 | 초안 |
| 10 | P2 | [복원 테스트 임시 폴더 격리](2026-12-26-restore-test-temp-isolation.md) | 검증 | 초안 |
| 11 | P2 | [Windows 신규 실행 파일 실패](2026-12-26-windows-new-exe-failures.md) | 검증 | 초안 |
| 12 | P2 | [Map 저장소 테스트의 병렬 간섭](2026-12-26-map-storage-test-interference.md) | 검증 | 초안 |
| 13 | P2 | [비동기 취소 테스트의 간헐 실패](2026-12-26-async-cancellation-test-flakiness.md) | 검증 | 초안 |
| 14 | P2 | [명세 코드 블록 컴파일 검사](2026-12-26-spec-code-block-check.md) | 검증 | 초안 |
| 15 | P2 | [표준 라이브러리 API 계약 검증 범위](2026-12-26-stdlib-api-coverage.md) | 검증 | 초안 |
| 16 | P2 | [릴리스 공개 심볼 비교](2026-12-26-release-symbol-comparison.md) | 검증 | 초안 |
| 17 | P3 | [LLVM의 i32 직접 보간](2026-12-26-llvm-i32-interpolation.md) | 컴파일러와 백엔드 | 초안 |
| 18 | P3 | [LLVM의 동명 impl 메서드](2026-12-26-llvm-impl-method-names.md) | 컴파일러와 백엔드 | 초안 |
| 19 | P3 | [LLVM의 계약 old 하강](2026-12-26-llvm-old-contracts.md) | 컴파일러와 백엔드 | 초안 |
| 20 | P3 | [LLVM의 std.par 하강](2026-12-26-llvm-std-par.md) | 컴파일러와 백엔드 | 초안 |
| 21 | P3 | [LLVM의 Python FFI 동적 브리지](2026-12-26-llvm-python-ffi-bridge.md) | 컴파일러와 백엔드 | 초안 |
| 22 | P3 | [WASM 리스트 변경 메서드](2026-12-26-wasm-list-mutations.md) | 컴파일러와 백엔드 | 초안 |
| 23 | P3 | [WASM 다른 모듈 const](2026-12-26-wasm-imported-const.md) | 컴파일러와 백엔드 | 초안 |
| 24 | P3 | [WASM 함수 값](2026-12-26-wasm-function-values.md) | 컴파일러와 백엔드 | 초안 |
| 25 | P3 | [u64 함수 값](2026-12-26-u64-function-values.md) | 컴파일러와 백엔드 | 초안 |
| 26 | P3 | [네이티브 맵의 미지원 값](2026-12-26-native-map-unsupported-values.md) | 컴파일러와 백엔드 | 초안 |
| 27 | P3 | [태스크 스코프를 넘는 옵션 캡처](2026-12-26-task-scope-optional-captures.md) | 컴파일러와 백엔드 | 초안 |
| 28 | P3 | [LLVM 교차 타깃과 오브젝트 방출](2026-12-26-llvm-cross-target-objects.md) | 컴파일러와 백엔드 | 초안 |
| 29 | P4 | [읽기 전용 인라인 호출의 참조 계수](2026-12-26-inline-borrowed-rc.md) | 컴파일러와 백엔드 | 초안 |
| 30 | P4 | [Map COW trivial 값 복제](2026-12-26-map-cow-trivial-clone.md) | 성능 최적화 | 초안 |
| 31 | P4 | [LLVM Map 빌린 순회](2026-12-26-llvm-map-borrowed-iteration.md) | 성능 최적화 | 초안 |
| 32 | P4 | [Cranelift Map 빌린 투영](2026-12-26-cranelift-map-borrowed-projection.md) | 성능 최적화 | 초안 |
| 33 | P4 | [Map 조회의 Some 상자 할당](2026-12-26-map-option-allocation.md) | 성능 최적화 | 초안 |
| 34 | P4 | [Map 조회 오버헤드](2026-12-26-map-lookup-overhead.md) | 성능 최적화 | 초안 |
| 35 | P4 | [정렬 핫 패스 성능](2026-12-26-sorting-hot-path.md) | 성능 최적화 | 초안 |
| 36 | P4 | [Id 그래프 최대 메모리](2026-12-26-id-graph-peak-memory.md) | 검증 | 초안 |
| 37 | P5 | [std.net 바이트 I/O와 UTF-8](2026-12-26-std-net-byte-io.md) | 표준 라이브러리 | 초안 |
| 38 | P5 | [고유 임시 파일](2026-12-26-unique-temp-files.md) | 표준 라이브러리 | 초안 |
| 39 | P5 | [크기 제한 및 청크 I/O](2026-12-26-bounded-io.md) | 표준 라이브러리 | 초안 |
| 40 | P5 | [표준 파일 핸들](2026-12-26-file-handles.md) | 표준 라이브러리 | 초안 |
| 41 | P5 | [HTTP 요청과 응답 값 타입](2026-12-26-http-value-types.md) | 표준 라이브러리 | 초안 |
| 42 | P5 | [HTTP 연결 재사용](2026-12-26-http-connection-reuse.md) | 표준 라이브러리 | 초안 |
| 43 | P5 | [HTTP 서버 단계별 종료](2026-12-26-http-graceful-shutdown.md) | 표준 라이브러리 | 초안 |
| 44 | P5 | [프로세스 스트리밍](2026-12-26-process-streaming.md) | 표준 라이브러리 | 초안 |
| 45 | P5 | [장기 실행 프로세스](2026-12-26-long-running-processes.md) | 표준 라이브러리 | 초안 |
| 46 | P5 | [자식 프로세스 트리 제어](2026-12-26-process-tree-control.md) | 표준 라이브러리 | 초안 |
| 47 | P5 | [JSON 유연한 디코딩](2026-12-26-json-flexible-decoding.md) | 표준 라이브러리 | 초안 |
| 48 | P5 | [DB 타입 있는 바인딩](2026-12-26-db-typed-bindings.md) | 표준 라이브러리 | 초안 |
| 49 | P5 | [타입 별칭](2026-12-26-type-aliases.md) | 언어 | 초안 |
| 50 | P5 | [트레이트 기본 메서드](2026-12-26-trait-default-methods.md) | 언어 | 초안 |
| 51 | P5 | [메서드 참조](2026-12-26-method-references.md) | 언어 | 초안 |
| 52 | P5 | [가변 캡처 클로저](2026-12-26-mutable-closure-captures.md) | 언어 | 초안 |
| 53 | P5 | [트레이트 객체](2026-12-26-trait-objects.md) | 언어 | 초안 |
| 54 | P5 | [운영체제 스크립트 런처](2026-12-26-os-script-launcher.md) | 도구 | 초안 |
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
