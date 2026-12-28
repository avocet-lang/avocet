# 백로그

기존 미배정 작업은 이슈별 [hotfix 계획](../hotfix/README.md)으로 옮겼다. 계획은 초안이며 실행·승인·일정 배정을 의미하지 않는다. 기존 항목의 순서와 분류는 아래 목록에 유지한다. 각 계획에서 이전 관찰과 검증되지 않은 사항을 확인할 수 있다.

## 검토 필요

hotfix를 진행하면서 찾았으나 언어 규칙이나 설계의 결정이 먼저 필요한 사안이다. 결정되면 hotfix 계획이나 마일스톤으로 옮긴다.

- **연속한 튜플 인덱스 `v.0.0`:** 어휘 분석이 `0.0`을 실수로 읽어 `E1021`로 거부한다. `(v.0).0`은 통과한다. 두 명세가 이 표기를 허용하는지 정하고, 허용하지 않으면 괄호를 제안하는 진단을 검토한다. [숫자 변환 hotfix](../hotfix/completed/2026-12-26-typed-numeric-conversion.md)에서 발견했다.
- **변환 인자로 쓴 큰 정수 리터럴:** `u64(18446744073709551615)`와 `f64(18446744073709551615)`는 인자를 `i64`로 읽어 `E4001`로 거부한다. `let n: u64 = 18446744073709551615`는 통과한다. 명세는 `f64(18446744073709551615)`를 변환의 예로 들지만 변환 인자인 리터럴의 타입은 정하지 않는다. 변환 대상 타입을 따를지, `i64`를 넘으면 `u64`로 볼지, 현재처럼 거부하고 명세의 예를 고칠지 정한다. [시프트 횟수 hotfix](../hotfix/completed/2026-12-26-compound-shift-count-type.md)에서 발견했다.
- **취소된 태스크를 `await`한 결과:** 완료 전에 취소된 자식의 핸들을 취소되지 않은 부모가 `await h`로 기다리면 트랩한다. 네이티브 문구가 `contract or assertion failed`이고 오류 코드가 없으며 명세도 이 경우를 정하지 않는다. 전용 코드의 트랩으로 둘지, `Result`로 돌려줄지 정한다. [hotfix](../hotfix/completed/2026-12-26-cancelled-task-async-call.md)에서 발견했다.
- **공개 타입 안의 비공개 타입:** `pub struct`의 필드와 `pub enum`의 payload에는 비공개 타입을 쓸 수 있다. 네이티브에서는 통과하지만 공개 함수가 그 타입을 쓰면 WASM은 WIT에 타입이 없다는 내부 오류를 `E4017`로 보고한다. 함수 시그니처처럼 `E4028`로 거부할지, 비공개 필드를 감춘 타입으로 허용하고 WASM 진단만 고칠지 정한다. `pub fn`의 비공개 트레이트 제한도 함께 정한다. [공개 시그니처 hotfix](../hotfix/completed/2026-12-26-public-function-private-types.md)에서 확인했다.
- **계약식에서 허용할 호출:** 명세의 `requires <expr>`와 `ensures <expr>`는 식을 제한하지 않지만, 함수나 메서드를 호출하면 `check`를 통과한 뒤 빌드에서 실패한다. 모든 호출을 허용할지, 부작용이 없는 호출만 허용할지, 현재처럼 지원하지 않고 `check`에서 진단할지 정한다. `invariant`에도 같은 규칙을 쓸지 함께 정한다. [hotfix 계획](../hotfix/2026-12-26-contract-clause-calls.md)에 재현 방법이 있다.

## 결함

- [합쳐진 내적이 해제된 리스트를 읽음](../hotfix/completed/2026-12-26-fused-dot-freed-lists.md)
- [std.par.zip_map의 길이 계약을 검사하지 않음](../hotfix/completed/2026-12-26-par-zip-map-length-contract.md)
- [Duration.div가 변수로 나누는 호출을 거부함](../hotfix/completed/2026-12-26-duration-div-variable.md)
- [계약식의 함수·메서드 호출이 빌드에서 실패함](../hotfix/2026-12-26-contract-clause-calls.md)
- [취소된 태스크가 await 없이 호출한 비동기 함수의 빈 결과](../hotfix/completed/2026-12-26-cancelled-task-async-call.md)
- [공개 함수 시그니처의 비공개 타입](../hotfix/completed/2026-12-26-public-function-private-types.md)
- [깊이가 다른 옵션 비교](../hotfix/completed/2026-12-26-optional-depth-equality.md)
- [WIT 공개 이름 충돌](../hotfix/completed/2026-12-26-wit-name-collisions.md)
- [시프트 복합 대입의 횟수 타입 추론](../hotfix/completed/2026-12-26-compound-shift-count-type.md)
- [비동기 함수의 스택 값을 중단 뒤에 읽음](../hotfix/completed/2026-12-26-async-stack-values.md)
- [맵 원소의 부분 대입이 우변의 변경을 덮어씀](../hotfix/completed/2026-12-26-map-entry-writeback.md)

## 언어

`where` 절은 필요성이 확인될 때까지 보류한다.

- [타입 별칭](../hotfix/2026-12-26-type-aliases.md)
- [where 절](../hotfix/2026-12-26-where-clauses.md)
- [메서드 참조](../hotfix/2026-12-26-method-references.md)
- [트레이트 객체](../hotfix/2026-12-26-trait-objects.md)
- [트레이트 기본 메서드](../hotfix/2026-12-26-trait-default-methods.md)
- [가변 캡처 클로저](../hotfix/2026-12-26-mutable-closure-captures.md)
- [복합 대입의 왼쪽 값 평가 시점](../hotfix/completed/2026-12-26-compound-assignment-evaluation.md)

## 컴파일러와 백엔드

LLVM 픽스처 및 Release 정책의 기존 완료 기록은 [0.1.7-w8~w9](schedule-0.1.7.md)와 [ADR-0026](../adr/0026-strict-llvm-release-policy-and-async-lowering.md)을 참고한다.

- [LLVM의 계약 old 하강](../hotfix/completed/2026-12-26-llvm-old-contracts.md)
- [LLVM의 std.par 하강](../hotfix/completed/2026-12-26-llvm-std-par.md)
- [LLVM의 i32 직접 보간](../hotfix/completed/2026-12-26-llvm-i32-interpolation.md)
- [LLVM의 동명 impl 메서드](../hotfix/completed/2026-12-26-llvm-impl-method-names.md)
- [LLVM의 재귀 enum](../hotfix/completed/2026-12-28-llvm-recursive-enum.md)
- [`std.par` 커널의 함수 호출과 부동소수점 `min`·`max`](../hotfix/completed/2026-12-28-par-kernel-calls.md)
- [LLVM의 Python FFI 동적 브리지](../hotfix/completed/2026-12-26-llvm-python-ffi-bridge.md)
- [LLVM 교차 타깃과 오브젝트 방출](../hotfix/2026-12-26-llvm-cross-target-objects.md)
- [WASM 함수 값](../hotfix/completed/2026-12-26-wasm-function-values.md)
- [WASM 다른 모듈 const](../hotfix/completed/2026-12-26-wasm-imported-const.md)
- [u64 함수 값](../hotfix/completed/2026-12-26-u64-function-values.md)
- [읽기 전용 인라인 호출의 참조 계수](../hotfix/completed/2026-12-26-inline-borrowed-rc.md)
- [반복문 레코드의 분기 읽기](../hotfix/completed/2026-12-26-loop-record-branch-reads.md)
- [네이티브 맵의 미지원 값](../hotfix/completed/2026-12-26-native-map-unsupported-values.md)
- [태스크 스코프를 넘는 옵션 캡처](../hotfix/2026-12-26-task-scope-optional-captures.md)
- [WASM 리스트 변경 메서드](../hotfix/completed/2026-12-26-wasm-list-mutations.md)

## 성능 최적화

기존 목록의 우선순위를 유지한다. 버전이 배정된 `Option`·`Result` 표현은 [0.2 마일스톤](milestone-0.2.md)에 있다.

- [Map COW trivial 값 복제](../hotfix/completed/2026-12-26-map-cow-trivial-clone.md)
- [LLVM Map 빌린 순회](../hotfix/completed/2026-12-26-llvm-map-borrowed-iteration.md)
- [Cranelift Map 빌린 투영](../hotfix/2026-12-26-cranelift-map-borrowed-projection.md)
- [Map 조회의 Some 상자 할당](../hotfix/2026-12-26-map-option-allocation.md)
- [Map 조회 오버헤드](../hotfix/2026-12-26-map-lookup-overhead.md)
- [정렬 핫 패스 성능](../hotfix/2026-12-26-sorting-hot-path.md)
- [List Pool Closure 공통 값 저장](../hotfix/2026-12-26-shared-value-storage.md)

## 표준 라이브러리

- [std.net 바이트 I/O와 UTF-8](../hotfix/2026-12-26-std-net-byte-io.md)
- [크기 제한 및 청크 I/O](../hotfix/2026-12-26-bounded-io.md)
- [표준 파일 핸들](../hotfix/2026-12-26-file-handles.md)
- [고유 임시 파일](../hotfix/2026-12-26-unique-temp-files.md)
- [HTTP 요청과 응답 값 타입](../hotfix/2026-12-26-http-value-types.md)
- [HTTP 연결 재사용](../hotfix/2026-12-26-http-connection-reuse.md)
- [HTTP 서버 단계별 종료](../hotfix/2026-12-26-http-graceful-shutdown.md)
- [WebSocket API 위치와 구현](../hotfix/2026-12-26-websocket-api.md)
- [장기 실행 프로세스](../hotfix/2026-12-26-long-running-processes.md)
- [프로세스 스트리밍](../hotfix/2026-12-26-process-streaming.md)
- [자식 프로세스 트리 제어](../hotfix/2026-12-26-process-tree-control.md)
- [JSON 유연한 디코딩](../hotfix/2026-12-26-json-flexible-decoding.md)
- [DB 타입 있는 바인딩](../hotfix/2026-12-26-db-typed-bindings.md)

## 도구

- [운영체제 스크립트 런처](../hotfix/2026-12-26-os-script-launcher.md)
- [Homebrew 배포](../hotfix/2026-12-26-homebrew-distribution.md)
- [Cargo 배포](../hotfix/2026-12-26-cargo-distribution.md)
- [WinGet 배포](../hotfix/2026-12-26-winget-distribution.md)
- [원격 패키지 레지스트리](../hotfix/2026-12-26-remote-package-registry.md)

## 검증

- [Map 저장소 테스트의 병렬 간섭](../hotfix/completed/2026-12-26-map-storage-test-interference.md)
- [비동기 취소 테스트의 간헐 실패](../hotfix/2026-12-26-async-cancellation-test-flakiness.md)
- [CUDA DLPack 왕복 검증](../hotfix/2026-12-26-cuda-dlpack-roundtrip.md)
- [Linux 및 ARM64 CPU 성능 검증](../hotfix/2026-12-26-cpu-performance-linux-arm64.md)
- [Id 그래프 최대 메모리](../hotfix/2026-12-26-id-graph-peak-memory.md)
- [현재 명세 LLM 자가 치유율](../hotfix/2026-12-26-llm-self-healing-remeasurement.md)
- [표준 라이브러리 API 계약 검증 범위](../hotfix/completed/2026-12-26-stdlib-api-coverage.md)
- **표준 라이브러리의 테스트 누락:** 공개 API 계약 333개 중 72개(정상 결과 19개, `Err` 44개, `none` 5개, 트랩 4개)에 테스트가 없다. `Err` 누락은 `std.fs` 15개, `std.http`와 `std.net` 각 8개, `std.db` 7개, `std.tensor` 6개다. 이름은 [보고서](../reports/stdlib-api-coverage.md#테스트가-없는-계약)에 있다.
- [릴리스 공개 심볼 비교](../hotfix/2026-12-26-release-symbol-comparison.md)
- [명세 코드 블록 컴파일 검사](../hotfix/completed/2026-12-26-spec-code-block-check.md)
- [복원 테스트 임시 폴더 격리](../hotfix/completed/2026-12-26-restore-test-temp-isolation.md)
- [Windows 신규 실행 파일 실패](../hotfix/2026-12-26-windows-new-exe-failures.md)
