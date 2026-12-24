# 백로그

버전을 정하지 않은 작업이다. 먼저 진행할 항목은 [0.1.1 이후 개선 계획](milestone-0.1.md)에 있다. 시작할 때 [마일스톤](milestone-0.1.md)으로 옮기고, 필요한 명세나 설계를 먼저 쓴다.

## 결함

위에 있을수록 먼저 고친다. 원인을 아는 구조 문제는 [기술 부채](technical-debt.md)에 있다.

- [왼쪽 `none`과 타입이 덜 정해진 `Result`의 비교](../hotfix/2026-12-23-equality-operand-typing.md)
- [`Pool<Id<T>>`의 코드 생성 실패](../hotfix/2026-12-23-pool-of-id-native-codegen.md)

## 언어

- `type` 별칭.
- `where` 절. 필요성이 확인될 때까지 보류한다.
- `TaskHandle<T>?`를 태스크 스코프 안에서 쓰는 규칙. 명세는 스코프 탈출(`E2044`)만 금지한다. [RFC-0025의 미해결 질문](../rfcs/0025-unified-value-storage-and-release.md#unresolved-questions)
- 메서드 참조, 트레이트 객체, 트레이트 기본 메서드, 가변 캡처 클로저.

## 컴파일러와 백엔드

- 남은 18개 함수의 [LLVM 하강](../design/codegen/llvm.md#known-limitations). 비동기, 문자열 순회, 시스템 모듈이 해당한다.
- `0.1.5-w9` Map 테스트 중 확인된 LLVM 하강 폴백(Cranelift 전환) 해소:
  - **Map 계약식(`assert values.len == 3`, `assert(values.len == 3)`, `requires`/`ensures`의 `values.len`) 및 직접 필드·튜플 투영(`m[k].field`, `m[k].0`):** [`lower.rs`](../../crates/avocet-codegen-mlir/src/lower.rs)의 계약식 하강(`lower_contract_atom`)이 Map 수신자에도 `avocet.map_len` 대신 `avocet.len(!avocet.obj)`를 방출해 `requires values.len == 3` 등의 Release 빌드와 `assert values.len == 3` MLIR 하강에서 LLVM 폴백(`operation 'avocet.len(!avocet.obj)'`)이 발생한다. 또한 `m[k].field`·`m[k].0`(레코드·제네릭/재귀 레코드·튜플 원소)도 리스트 길이/경계 검사 경로(`avocet.len(!avocet.obj)`)로 내려가 함수 전체가 Cranelift로 폴백된다. [성능 최적화 #3](#성능-최적화)의 빌린 투영과 함께 해소한다.
  - **`std.json` (`std.json.encode`·`std.json.decode`) LLVM 하강 미지원:** `avocet-codegen-mlir`에 `std.json.*` 하강 경로가 없어 JSON 직렬화·역직렬화를 호출하는 함수는 Release 빌드에서 Cranelift로 폴백된다(예: [`map_narrow_json.avo`](../../tests/llvm_values/map_narrow_json.avo)의 `check_json` — `operation 'std.json.decode'`).
  - **`std.time` 생성·호출 함수의 LLVM 하강 미지원 (`Duration` 직접 생성 불가):** `std.time.ms`·`sec`·`us`·`ns`·`secs_f64` 등 `Duration` 생성자와 시간 연산을 호출하는 함수가 `operation 'std.time.ms'` 등으로 Cranelift에 남아, LLVM 함수 내부에서 `Duration`을 직접 생성하지 못하고 Cranelift 호출자에서 생성해 매개변수로 전달해야 한다([LLVM 제한](../design/codegen/llvm.md#known-limitations), [`verify-map-asan.py`](../../tools/verify-map-asan.py)).
  - **Map 레코드 필드 투영 뒤 `.len` 메서드 호출:** [`map_record_projection.avo`](../../tests/llvm_values/map_record_projection.avo)의 `record_field_projection`에서 `method '.len'`이 LLVM으로 하강되지 않고 Cranelift로 폴백된다.
- Release의 Cranelift 자동 전환 제거. LLVM이 없을 때의 설치 안내와 오류 동작을 먼저 정한다. [초기 제안](../archive/historical-plans/llvm-lowering-completion-plan.md#l8-release-자동-fallback-제거-및-정책-전환-p0-최종-단계)
- WASM의 `?`, `defer`, 전역 `const`, 맵, 트레이트 메서드, 문자열 메서드, 함수 값. [현재 범위](../reference/target-support.md#언어-기능)
- `u64` 함수 값과 `Id<T>` 캡처. [함수 값의 제한](../design/codegen/function-values.md#known-limitations)
- 네이티브 값의 저장과 해제 분류 단일화. [RFC-0025](../rfcs/0025-unified-value-storage-and-release.md)의 검토와 승인이 먼저다. 다음 `E4017`이 여기에 속한다.
  - 힙 상자 복합 값 내부의 `Duration`·`Instant` 생성 및 저장: 튜플 원소(`(std.time.Duration, i64)`)와 enum payload(`E.D(std.time.Duration)`)에서 `E4017`이 발생한다(`Duration?`·`Result<Duration, E>`·`[Duration]`·`Pool<Duration>`·Map 값은 지원).
  - enum payload와 풀의 `i32?`·`u8?` 등 좁은 정수 옵션과 `Result`
  - 레코드 필드와 enum payload의 제네릭 레코드 옵션과 `Result`
  - 튜플·enum payload·클로저 캡처의 `Id<T>`/`Id<T>?` (`Optional`·`Result` 2-word 상자는 `0.1.5`에서 지원 완료)
  - `Pool<T>?`, `Result<Pool<T>, E>`
  - 백엔드만 거부하는 `ffi.View<T>?`·`ffi.PinGuard<T>?` 매개변수의 프런트엔드 진단
- 네이티브 맵의 미지원 언어 공통 값 형태(`[{i64: str}]`, 다중 워드 enum payload, `fn(u64) -> ()` 등). 일반 저장 가능 값(`Duration`, `i64?`, `Duration?`, 옵션 enum, `Result`, `Id<T>?` 등)은 `0.1.5` LANG-7에서 지원 완료했다.
- 태스크 스코프를 넘는 옵션 캡처. payload와 관계없이 `E4017`이다.
- WASM의 `Duration` 구조적 `==`.
- WASM의 리스트 `pop`, `insert`, `remove`, `clear`. 지금은 빌드에서 거부한다.
- `check`에 타깃을 지정하는 방법. 지금은 WASI 미지원을 빌드할 때만 알 수 있다.

## 성능 최적화

위에 있을수록 우선순위가 높다. 이미 목표에 미달한 기존 회귀·부채는 [기술 부채](technical-debt.md)에, 버전이 배정된 `Option`·`Result` 무할당 표현은 [0.2 마일스톤](milestone-0.2.md)에 둔다. 착수 시 설계나 RFC를 먼저 검토하고 [성능 목표](../quality/performance-targets.md)의 측정 규칙으로 검증한다.

1. **Map COW trivial 값 테이블 직접 복제(재해싱 제거):** `map_cow_clone`은 0.1.5에서 `1dee470` 대비 Windows −76.86% / Linux −53.20% 개선됐으나 Rust `HashMap::clone()` 대비 7.84×~8.11×다([Windows 보고서](../reports/benchmarks/0.1.5-w8-map-perf5-windows.md), [Linux 보고서](../reports/benchmarks/0.1.5-w9-map-perf5-linux.md)). `clone_into == null`인 `ZeroSized`·`Inline8`·`Inline16` 테이블에 한해 재해싱 없이 원시 버퍼를 복제하도록 최적화한다.
2. **LLVM Map 빌린 순회([RFC-0018](../rfcs/0018-common-iteration-design.md)) 전환:** 현재 LLVM Map 순회는 `keys` 목록을 만들고 항목마다 값을 복제·튜플 할당한다([범용 Map 값 저장 설계](../design/memory/generic-map-value-storage.md#performance-considerations)). `avocet_map_iter_*_v1` 빌린 반복자 경로로 전환해 항목별 할당을 0회로 줄인다.
3. **`map[key].field`·`map[key].len` 빌린 투영:** 필드·길이만 읽을 때 소유 조회(`avocet_map_get_owned_v1`)와 임시 값 해제를 생략하고 `avocet_map_lookup_borrowed_v1`을 사용한다. LLVM에서 `m[k].len` 체이닝이 Cranelift로 전환되는 경로도 함께 해소한다.
4. **`Map.get`·`remove`의 `Some` 상자 할당 제거:** `match m.get(k)`·`??` 소비 지점과 부재 분기를 결합해 임시 `Some` 힙 상자를 생략한다. 근본 표현 개선은 [0.2.0 마일스톤](milestone-0.2.md)의 상자 없는 `Option`·`Result`와 연계한다.
5. **Map 조회·정렬 핫 패스 오버헤드 축소:** 스칼라·문자열·Optional Map 조회(Rust 대비 1.47×~1.88×, [0.1.5-w8 측정 보고서](../reports/benchmarks/0.1.5-w8-map-perf5-windows.md))의 런타임 호출·인라인 경계 비용과 `PERF-6` 정렬 미달 항목([기술 부채](technical-debt.md))의 범위 분석·병합 루프를 개선한다.
6. **`List`·`Pool`·`Closure`의 공통 값 저장·해제 이관:** [RFC-0025](../rfcs/0025-unified-value-storage-and-release.md) 승인 후 Map에서 검증한 descriptor·인라인 저장 정책을 다른 컨테이너로 확장한다.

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

- `AVOCET_TEST_REQUIRE_LLVM=1`에서 실패하는 `week97` 테스트 하나 정리. [테스트 기대값 계획](../hotfix/2026-12-23-equality-test-expectations.md)
- CUDA 러너에서 PyTorch DLPack 왕복(GPU-5).
- Linux와 ARM64에서 C·Rust 대비 CPU 성능 측정.
- `Id<T>` 그래프의 최대 메모리 사용량.
- 현재 명세를 사용한 LLM 자가 치유율 재측정. 기존 기록은 이전 명세 기준이다.
- 표준 라이브러리 핵심 API의 테스트와 계약 범위 수치.
- 릴리스 사이의 공개 심볼 자동 비교.
- 명세의 코드 블록 컴파일 검사.
