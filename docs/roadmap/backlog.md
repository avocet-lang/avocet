# 백로그

버전을 정하지 않은 작업이다. 먼저 진행할 항목은 [0.1.1 이후 개선 계획](milestone-0.1.md)에 있다. 시작할 때 [마일스톤](milestone-0.1.md)으로 옮기고, 필요한 명세나 설계를 먼저 쓴다.

## 결함

위에 있을수록 먼저 고친다. 원인을 아는 구조 문제는 [기술 부채](technical-debt.md)에 있다.

- 안쪽 블록에서 같은 이름으로 가린 변수의 필드에 `push`하면 네이티브 실행 파일이 세그먼트 폴트로 끝날 수 있다. `let mut b = Bag { .. }`, `let c = b` 뒤의 `if` 안에 다시 `let mut b = Bag { .. }`를 두고 `b.items.push(1)`, 블록 밖에서 `b.items.push(5)`를 부르면 재현된다. Perceus가 `b.items.push`의 수신자를 이름으로만 찾아 두 `b`를 모두 살아 있는 것으로 보고 해제한다. 호출의 수신자를 이름이 아닌 `LocalId`로 전달해야 한다.
- 비동기 함수 본문에 `match`가 있으면 `check`는 통과하지만 `run`이 컴파일러 panic으로 끝난다(`jit.rs`의 `Return` 하강, "no entry found for key"). 같은 자리의 `if`는 정상이다.
- `Pool<Id<T>>`는 `check`를 통과하지만 코드 생성이 Cranelift 검증 오류로 실패한다. [RFC-0025](../rfcs/0025-unified-value-storage-and-release.md)를 적용하기 전에는 `E4017`로 거부해야 한다.
- `Option<Gen<i64>>`처럼 `>>`로 끝나는 타입 일부를 파서가 `E1025`로 거부한다. `> >`로 띄어 쓰면 통과한다. 식의 `Pool.new<Gen<i64>>()`도 같다.

## 언어

- `type` 별칭.
- `where` 절. 필요성이 확인될 때까지 보류한다.
- `TaskHandle<T>?`를 태스크 스코프 안에서 쓰는 규칙. 명세는 스코프 탈출(`E2044`)만 금지한다. [RFC-0025의 미해결 질문](../rfcs/0025-unified-value-storage-and-release.md#unresolved-questions)
- 메서드 참조, 트레이트 객체, 트레이트 기본 메서드, 가변 캡처 클로저.

## 컴파일러와 백엔드

- 남은 18개 함수의 [LLVM 하강](../design/codegen/llvm.md#known-limitations). 비동기, 문자열 순회, 시스템 모듈이 해당한다.
- 옵션 `==`의 LLVM 하강. 지금은 이 비교가 있는 함수가 Cranelift로 전환된다.
- Release의 Cranelift 자동 전환 제거. LLVM이 없을 때의 설치 안내와 오류 동작을 먼저 정한다. [초기 제안](../archive/historical-plans/llvm-lowering-completion-plan.md#l8-release-자동-fallback-제거-및-정책-전환-p0-최종-단계)
- WASM의 `?`, `defer`, 전역 `const`, 맵, 트레이트 메서드, 문자열 메서드, 함수 값. [현재 범위](../reference/target-support.md#언어-기능)
- `u64` 함수 값과 `Id<T>` 캡처. [함수 값의 제한](../design/codegen/function-values.md#known-limitations)
- 네이티브 값의 저장과 해제 분류 단일화. [RFC-0025](../rfcs/0025-unified-value-storage-and-release.md)의 검토와 승인이 먼저다. 다음 `E4017`이 여기에 속한다.
  - 튜플 원소와 enum payload의 `Duration`·`Instant`
  - enum payload와 풀의 `i32?`·`u8?` 등 좁은 정수 옵션과 `Result`
  - 레코드 필드와 enum payload의 제네릭 레코드 옵션과 `Result`
  - `Result<Id<T>, E>`, 튜플·enum payload·클로저 캡처의 `Id<T>?`
  - `Pool<T>?`, `Result<Pool<T>, E>`
  - 백엔드만 거부하는 `ffi.View<T>?`·`ffi.PinGuard<T>?` 매개변수의 프런트엔드 진단
- 네이티브 맵 값의 `Duration`, `i64?`, `Duration?`, 옵션 enum, `Result`. 승인된 [RFC-0008](../rfcs/0008-generic-map-value-storage.md)의 범위이며 LANG-7에서 다루지 않은 형태가 남으면 여기서 진행한다.
- 태스크 스코프를 넘는 옵션 캡처. payload와 관계없이 `E4017`이다.
- WASM의 `Duration` 구조적 `==`.
- WASM의 리스트 `pop`, `insert`, `remove`, `clear`. 지금은 빌드에서 거부한다.
- `check`에 타깃을 지정하는 방법. 지금은 WASI 미지원을 빌드할 때만 알 수 있다.

## 표준 라이브러리

확장 전에 정할 계약은 [API 호환성](../design/stdlib/api-compatibility.md#interfaces-and-contracts), 검토 배경은 [0.1.0 동결 전 검토](../archive/historical-plans/stdlib-api-review-before-v0.1.0-freeze.md)에 있다.

- `std.net`의 `[u8]` 읽기와 쓰기, UTF-8 변환.
- 크기를 제한한 읽기와 청크 I/O, 파일 핸들, 고유 임시 파일.
- HTTP 요청·응답 값 타입, 연결 재사용, 서버의 단계별 종료.
- WebSocket. 표준 라이브러리와 별도 패키지 중 위치를 정한다.
- 장기 실행 프로세스, 스트리밍, 자식 프로세스 트리 제어.
- JSON의 유연한 디코딩, DB의 타입 있는 바인딩.

## 도구

- OS가 직접 실행하는 스크립트 런처. 인자 전달과 종료 상태가 `avocet run`과 같아야 한다.
- 패키지 채널(Homebrew, Cargo, WinGet) 배포.
- 원격 패키지 레지스트리.

## 검증

- `hotfix` 브랜치(2026-12-23)에서 실패하는 테스트 8개 정리. 시간 타입 [Hotfix](../hotfix/2026-12-22-native-builtin-optional-support.md#검증-및-완료-조건) 전에도 같은 원인으로 실패했다.
  - `remediation_r1_e2e`의 `checked_ui_fixtures_execute_inline_tests`: `remediation_r2_checked.avo`가 중단되면서 같은 샤드의 뒤 fixture를 가린다. 먼저 고친다.
  - `remediation_r2_e2e`의 `character_loops_and_checked_field_updates_are_released`
  - `ui_jit_tests`의 `utf8_iteration_allocates_only_required_string_values`
  - `week88`의 `function_value_equality_and_printing_are_rejected`
  - `week93`의 `utf8_iteration_compiles_every_function_with_llvm_and_matches_debug`
  - `week97`의 `list_mutation_matches_debug_and_preserves_cow_ownership`
  - `avocet-hir`의 `rejects_equality_on_types_without_value_equality`
  - `atomic_promotion_tests`의 `checks_stdlib_arena_avo_and_cyclic_graph_end_to_end`
- CUDA 러너에서 PyTorch DLPack 왕복(GPU-5).
- Linux와 ARM64에서 C·Rust 대비 CPU 성능 측정.
- `Id<T>` 그래프의 최대 메모리 사용량.
- 현재 명세를 사용한 LLM 자가 치유율 재측정. 기존 기록은 이전 명세 기준이다.
- 표준 라이브러리 핵심 API의 테스트와 계약 범위 수치.
- 릴리스 사이의 공개 심볼 자동 비교.
- 명세의 코드 블록 컴파일 검사.
