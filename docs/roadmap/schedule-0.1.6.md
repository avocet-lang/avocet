# 0.1.6 주간 일정 — 정확성·안정성 정비와 값 저장·해제 단일화

## Objective

[0.1.7 일정](schedule-0.1.7.md)(LANG-6 구조적 동등 비교·WASM-1·TOOL-4·LLVM-1)에 착수하기 전에, 현재 [기술 부채](technical-debt.md)·[Hotfix 목록](../hotfix/README.md)·[백로그](backlog.md)에 남아 있는 정확성·메모리 결함을 해소하고, 승인된 [RFC-0023](../rfcs/0023-pool-id-identity-stability-and-generation-exhaustion.md)과 [RFC-0025](../rfcs/0025-unified-value-storage-and-release.md)(검토·승인 선행)를 구현해 네이티브 값의 저장·해제 분류를 단일화한다. patch 범위와 완료 조건은 [0.1 마일스톤](milestone-0.1.md#016--정확성안정성-정비와-값-저장해제-단일화)에 둔다.

이전 `0.1.5`에서 Map에 도입한 `MapValuePlan`·`ValueDescriptorV1`·24B `Optional`/`Result` 상자 기반을 `Tuple`·`Enum`·`List`·`Pool`·`Closure`로 확장함으로써, `0.1.7`의 `LANG-6`(비교 피연산자 타이핑, `Id<T>` payload Enum, `[Id<T>?]` LLVM List, `RFC-0023` `E3026`), `WASM-1`(`u64` 변환 계약 선행 확정), `LLVM-1`(`Pool<enum>`·Enum 안 Optional Record 등 폴백 제거)의 선행 차단을 해소한다.

## Related Documents

- [0.1 마일스톤](milestone-0.1.md) · [백로그](backlog.md) · [기술 부채](technical-debt.md) · [Hotfix 목록](../hotfix/README.md)
- [RFC-0019](../rfcs/0019-structural-value-comparison.md) · [RFC-0022](../rfcs/0022-unified-numeric-operations-and-arithmetic-semantics.md) · [RFC-0023](../rfcs/0023-pool-id-identity-stability-and-generation-exhaustion.md) · [RFC-0025](../rfcs/0025-unified-value-storage-and-release.md)
- [값 레이아웃](../design/memory/value-layout.md) · [범용 Map 값 저장](../design/memory/generic-map-value-storage.md) · [풀과 핸들](../design/memory/pool-and-handle.md) · [지연 해제](../design/memory/deferred-drop.md) · [Perceus](../design/memory/perceus.md) · [값 표현](../design/codegen/value-representation.md)
- [왼쪽 `none`과 `Result` 비교 Hotfix](../hotfix/completed/2026-12-23-equality-operand-typing.md) · [동등 비교 테스트 기대값 Hotfix](../hotfix/completed/2026-12-23-equality-test-expectations.md)
- [메모리 안전성](../quality/memory-safety.md) · [백엔드 일치](../quality/backend-parity.md) · [성능 목표](../quality/performance-targets.md) · [릴리스 기준](../quality/release-criteria.md)과 [릴리스 절차](../guides/contributing/release-process.md)

## Tasks

### 0.1.6-w1 — 긴급 정확성·메모리 결함 및 동등 비교 Hotfix 수정

- [x] **LLVM 좁은 정수 튜플 필드 오독 수정([기술 부채](technical-debt.md#구현)):** 레코드의 좁은 정수 튜플 필드(`small: (i32, u8)` 등)를 Cranelift와 LLVM이 동일한 `ValueLayouts::record_layout` 배치로 저장·읽도록 통일해 LLVM Release의 오독(200 대신 255)을 제거하고 영속 오브젝트 캐시(`tuple-layout-v5`, `v6-tuple-layout`)를 무효화했다.
  - 검증: `AVOCET_STRICT_ALLOC_AUDIT=1 AVOCET_TEST_REQUIRE_LLVM=1 cargo test --locked -p avocet-cli --test week94_llvm_workspace_e2e --test week97_llvm_pools_maps_e2e` (`narrow_integer_tuple_record_fields_match_across_cranelift_and_llvm`, 양방향 Cranelift↔LLVM 혼합·COW 스냅샷 포함)
- [x] **보관 콜백 트랩 정보 누적 누수 수정([기술 부채](technical-debt.md#구현)):** [`callback.rs`](../../runtime/avocet-rt/src/callback.rs)에서 활성 콜백 트랩 정보를 `Slot`에 직접 저장하고 해제된 콜백의 트랩 이력(`released_traps`)을 최근 4096개 FIFO 상한으로 제한했다(제거된 세대도 `E3022`를 보고한다).
  - 검증: `cargo test --locked -p avocet-rt` (`released_callback_traps_stay_bounded_across_one_million_cycles` — 100만 회 생성·해제 반복에서 `released_traps.len() == 4096` 유지) 및 `week92_ffi_callbacks_e2e`
- [x] **왼쪽 `none`과 `Result` 비교 결함 수정([Hotfix](../hotfix/completed/2026-12-23-equality-operand-typing.md)):** 타입을 끝까지 알 수 없는 `Err("a") == Err("a")`의 계약을 영문·한국어 명세([`avocet-spec.md`](../spec/avocet-spec.md), [`avocet-spec.ko.md`](../spec/avocet-spec.ko.md))에 먼저 확정하고, `none == x`·`none != x`(계약식·`Id<T>?` 포함)의 `E4017` 제거 및 양쪽 피연산자 추론 `Ok(1) == Err("e")`·`Err("e") == Ok(1)`·`Err("a") == Err("a")` 비교(`<error>` 진단 0건)를 구현했다.
  - 검증: `AVOCET_STRICT_ALLOC_AUDIT=1 AVOCET_TEST_REQUIRE_LLVM=1 AVOCET_REQUIRE_WASMTIME=1 cargo test --locked -p avocet-hir -p avocet-mir -p avocet-cli --test lang6_value_eq_functions_e2e --test lang6_llvm_eq_e2e` (JIT, Debug, 실제 LLVM Release fallback 0, `wasmtime 50.0.5` WASI 컴포넌트 실행 일치)
- [x] **기존 Hotfix 마무리([Hotfix](../hotfix/completed/2026-12-23-equality-test-expectations.md)):** `Ty::Fn` 임시 허용 음성 대조로 두 동등 비교 진단 테스트가 실패함을 확인·원복하고 두 Hotfix 문서를 `complete` 처리한 뒤 [백로그](backlog.md)와 [기술 부채](technical-debt.md)의 해결 항목을 정리했다.
  - 검증: `.venv\Scripts\python.exe tools\check-docs.py`

### 0.1.6-w2 — `u64` 변환 계약 확정 및 RFC-0023 Pool/Id generation 소진 구현

- [x] **`u64` 변환 의미론 확정 및 백엔드 적용([기술 부채](technical-debt.md#구현)):** 모든 정수 간 변환의 범위 검사(`u64(음수)`, `i64(u64 > i64::MAX)`, 좁은 정수(`u64 > max`) 모두 `E3021`), `f32(u64)`·`f64(u64)`의 부호 없는 IEEE 754 변환, `u64(f32)`·`u64(f64)`의 `[0.0, 2^64)` 범위 검사 및 0 방향 절삭(NaN·음수·`>= 2^64`는 `E3021`) 계약을 영문·한국어 명세([`avocet-spec.md`](../spec/avocet-spec.md), [`avocet-spec.ko.md`](../spec/avocet-spec.ko.md))에 확정하고 `const_eval`·Cranelift JIT/AOT(계약 포함)·LLVM Release·WASM에 적용했다.
  - 검증: `AVOCET_TEST_REQUIRE_LLVM=1 AVOCET_REQUIRE_WASMTIME=1 cargo test --locked -p avocet-cli --test cor6_integer_e2e --test remediation_r1_e2e` 및 `wasm_cli_e2e` Wasmtime CLI 게이트(`wasmtime 50.0.5` 컴포넌트·코어 실행 및 `E3021` 트랩 백트레이스 일치 확인; Python `wasmtime` 패키지 테스트는 미설치로 제외)
- [x] **RFC-0023 Pool/Id generation 소진 slot 폐기와 `E3026` 구현([RFC-0023](../rfcs/0023-pool-id-identity-stability-and-generation-exhaustion.md), [풀 설계](../design/memory/pool-and-handle.md)):** `Live(u32::MAX)` 제거/`clear` 시 generation `0` 내부 sentinel로 `Retired` 전환(free list 영구 제외), `clear`/COW/재배치 시 generation·retired 이력 보존(COW 복제 시 불필요한 pool ID 소비 제거 포함), slot·Pool identity 고갈 시 `E3026`(`pool_slot_identity_exhausted`, `pool_identity_exhausted`, `Pool.insert`/`Pool.new`/`Pool.with_capacity`, source span 포함, 상태·소유권 불변) 트랩을 런타임·Cranelift·LLVM·WASM에 구현했다.
  - 검증: `cargo test --locked -p avocet-rt` (`rfc0023_tests` 4건), `AVOCET_STRICT_ALLOC_AUDIT=1 AVOCET_TEST_REQUIRE_LLVM=1 cargo test --locked -p avocet-cli --test std_core_arena_e2e --test week97_llvm_pools_maps_e2e` (generation `1`/`u32::MAX - 1`/`u32::MAX` 경계 및 fault-injection 회귀 포함)

### 0.1.6-w3 — RFC-0025 승인 및 공통 `ReleasePlan` 단일화 (1~2단계)

#### 기존 아키텍처 정합성 및 `v0.1.5` 완료 범위 분리

`0.1.6-w3`는 기존 4축 설계와 상충하지 않도록 각 계층의 책임을 유지하고, `v0.1.5`에서 이미 완료된 항목은 재구현하지 않는다.

| 계층 | 도입 시점 | 단일 책임 (비충돌 경계) |
| --- | --- | --- |
| `ValueLayouts` ([DESIGN-MEM-006](../design/memory/value-layout.md)) | `0.1.0`·`0.1.4` (검증 완료) | 메모리 바이트 배치(`size`, `align`, `field_offsets`, `stride`, `tagged_box_size`, `ValueRepresentation`, `needs_rc`, `is_niche_optional`)의 유일한 원본 |
| `MapValuePlan` ([DESIGN-MEM-009](../design/memory/generic-map-value-storage.md)) | `0.1.5` (완료) | `avocet-mir/src/map_value.rs`의 구체 타입 유한 해제 그래프(`ReleaseId`·`ReleaseNode`·`ReleaseClass`), Map 지원 판정·v1 ABI·24B `Optional`/`Result` 상자 |
| `ReleasePlan` ([RFC-0025](../rfcs/0025-unified-value-storage-and-release.md)) | `0.1.6-w3` (진행 대상) | 별도 병렬 그래프를 신설하지 않고 `map_value.rs`의 기존 해제 그래프를 **전 네이티브 위치 공통 `ReleasePlan`으로 승격**하며, `MapValuePlan`은 그 위의 Map 전용 뷰/별칭으로 유지 |
| `ValueEqPlan` ([DESIGN-MIR-004](../design/mir/value-equality-plan.md), [DESIGN-FE-003](../design/frontend/structural-equality-lowering.md)) | `0.1.4`·`0.1.7` (진행 중) | 구조적 동등 비교 의미론 및 MIR 비교 함수(`__eq$...`) 생성 전용(저장·해제 분류와 직교) |

`v0.1.5`에서 이미 완료되어 `0.1.6-w3` 범위에서 제외하는 항목:

- 공통 `ValueLayouts` 기반 저장 표현 및 레이아웃(`0.1.5-w1`), `MapValuePlan` 구조적 소유권·typed release 그래프 및 재귀 참조(`ReleaseId`, 깊이 128/노드 4096 상한, `0.1.5-w2`), Map 지원 판정·백엔드 분류 단일화(`map_value_supported` 등 제거, `0.1.5-w2`·`w3`), `Optional`·`Result` 2-word(24B) payload 상자 및 Map 외부 `Id<T>??`·`Result<Id<T>, E>` 지원(`0.1.5-w5`), 대표 타입 행렬 및 소유권·ASAN 검증 인프라(`0.1.5-w6`~`w9`).

#### 신규 진행 과제

- [x] **RFC-0025 정식 승인 및 미해결 질문 4건 확정([RFC-0025](../rfcs/0025-unified-value-storage-and-release.md)):** 미해결 질문 4건(`avocet_list_drop_with_drop_at` 범용 폴백 + 기존 고속 경로 유지, `TaskHandle<T>?`·`TaskScope` 상자/컨테이너 저장 일괄 금지, `jit_task::promotable`의 `ReleasePlan` 구조 재사용 + 별도 동시성 정책 분리, `w4` 실측 기반 `> 3%` 회귀 시 1-word Pool 빠른 경로 도입)을 확정하고 `RFC-0025`를 `Accepted`로 전환한 뒤 [ADR-0025](../adr/0025-unified-value-storage-and-release.md)와 [공통 `ReleasePlan` 설계](../design/memory/release-plan.md)(`DESIGN-MEM-011`)를 작성했다.
  - 검증: `.venv\Scripts\python.exe tools\check-docs.py`
- [x] **기존 `MapValuePlan` 그래프의 공통 `ReleasePlan` 승격 및 `(구체 타입)` 캐시 도입:** [`release_plan.rs`](../../crates/avocet-mir/src/release_plan.rs)에 위치 중립 `ReleasePlan`·`ReleasePlanner`(모듈 단위 `Ty` 캐시 + `is_scoped_capability` 이중 차단)를 도입하고 [`map_value.rs`](../../crates/avocet-mir/src/map_value.rs)를 `MapValuePlan = ReleasePlan` 기반 Map 뷰로 유지해 기존 `DESIGN-MEM-009` 불변식(`I1`~`I15`)과 `map_value_plan_tests`를 보존했다.
- [x] **잔여 비-Map 백엔드 분류 단일화(`RFC-0025` 1~2단계):** Map 이외 위치에 남아 있던 분산 분류를 모두 공통 `ReleasePlan` 소비로 대체하고 `check`와 코드 생성이 동일한 계획·구조적 `E4017` 거부 사유를 공유하도록 통일했다(`emit_value_drop`의 미등록 해제 은폐 금지 불변식 포함).
  - Cranelift: `payload_kind`·`leaf_payload`·`native_tuple`·`list_field`·레거시 스캐너(`jit_ownership.rs`, -1,321줄), `value_kind`·`drop_symbol`(`jit_values.rs`), `pool_layouts`(`jit.rs`, `Pool<enum>`은 `w4` 전까지 크기 함수 유지)를 `ReleasePlan` 소비로 통합하고, `jit_task::promotable`/`promote_capture`(`jit_task.rs`)를 `ReleasePlan` 그래프 위 별도 동시성 정책으로 분리했다.
  - LLVM: [`lower.rs`](../../crates/avocet-codegen-mlir/src/lower.rs)의 독립 `release_kind`와 `native_enum_variant` 하드코딩 `leaf` 화이트리스트를 제거하고 공통 `ReleasePlan` 인코딩(`encode_release_plan`, `D(...)` `avocet_list_drop_with_drop_at` 포함)으로 통일했다(덤으로 `Enum(Some(Record))` LLVM 폴백 조기 해소).
- [x] **잔여 비-Map 미지원 및 중첩 상자 리스트 회귀 해소·검증:** `avocet_list_drop_with_drop_at`([`collections.rs`](../../runtime/avocet-rt/src/collections.rs))과 `specialize_cfg_records`의 비제네릭 struct/enum 필드 특화 및 `eval_index` 다중 인덱스 재생을 적용해 아래 항목을 JIT·Debug·실제 LLVM Release에서 검증했다.
  - 튜플·enum payload의 `Duration`/`Instant`, enum payload·풀의 좁은 정수 옵션(`i32?`, `u8?`)·`Result`, 레코드 필드·enum payload의 제네릭 레코드 옵션·`Result`
  - 중첩 상자 리스트(`[[(i64, str)]]`, `[[i64?]]`, `[{str: i64}]`, `[[[i64]]]`, [기술 부채](technical-debt.md#구현))의 네이티브 해제 및 `ReleasePlan` 제1불변식(`needs_rc == false ⇔ Trivial`) 전체 대표 타입 검사
  - 검증: `AVOCET_STRICT_ALLOC_AUDIT=1 AVOCET_TEST_REQUIRE_LLVM=1 cargo test --locked -p avocet-rt -p avocet-mir -p avocet-codegen-cranelift -p avocet-codegen-mlir -p avocet-cli` (`release_plan_tests`, `map_value_plan_tests`, `release_plan_e2e`, `map_matrix_e2e`, `remediation_r1_e2e`, `week85_check_build_parity_e2e`, `lang6_value_eq_functions_e2e` 전원 통과)

### 0.1.6-w4 — `Pool<T>`의 `ValueDescriptorV1` ABI 이관 (`RFC-0025` 3단계)

- [x] **지연 해제 재진입 선행 테스트:** 이관 전에 [`arena.rs`](../../runtime/avocet-rt/src/arena.rs)에 `reentrancy_tests`를 추가했다. 10만 단계로 중첩한 풀을 256 KiB 스택에서 해제하고, 자식으로 해제되는 풀 1,000개의 값이 각각 한 번 해제되는지 확인한다([지연 해제 설계](../design/memory/deferred-drop.md)).
  - 검증: `cargo test --locked -p avocet-rt`, Linux Nightly ASAN + LSan의 `avocet-rt` 전체 테스트(누수·오류 0건)
- [x] **`avocet_arena_*_v1` descriptor ABI 구현:** `Pool<T>`의 생성·삽입·조회·교체·제거·복사·COW를 `ValueDescriptorV1` 기반 `_v1` 함수로 옮겼다. `Pool<Id<T>>`·`Pool<Id<T>?>`([Hotfix 후속](../hotfix/completed/2026-12-23-pool-of-id-native-codegen.md)), `Pool<enum>`과 해제 계획이 있는 그 밖의 원소(좁은 스칼라, 리스트, Map, 풀 등)를 Cranelift와 실제 LLVM Release가 모두 지원한다.
  - 검증: `pool_id_layout_e2e`(JIT, 슬롯 canary, Debug, LLVM Release fallback 0, Cranelift↔LLVM 혼합, 엄격 할당 감사), [`verify-map-asan.py`](../../tools/verify-map-asan.py)(풀 픽스처 2개를 추가해 전 항목 통과)
- [x] **레거시 ABI 정리·캐시 무효화·성능 확인:** `avocet_arena_new_owned`·`avocet_arena_new_sized`를 포함한 1-word 함수를 제거하고 Cranelift·LLVM 오브젝트와 CLI 빌드 캐시의 식별자를 갱신했다. 15회 교대 측정에서 `> 3%` 회귀를 확인해 8바이트 원소의 빠른 경로를 `_v1` 함수 안에 두었다. LLVM Release의 `i64` 삽입과 `str` 조회는 약 +3%, Cranelift Debug의 `i64` 삽입은 약 +19%였고, 쓰지 않는 적재를 제거한 뒤 약 +5%(반환한 ID를 쓰면 약 +8%)가 남았다([측정 보고서](../reports/benchmarks/0.1.6-w4-pool-descriptor-windows.md)).
  - 검증: `AVOCET_STRICT_ALLOC_AUDIT=1 AVOCET_TEST_REQUIRE_LLVM=1 cargo test --locked -p avocet-rt -p avocet-cli --test std_core_arena_e2e --test pool_id_layout_e2e --test week97_llvm_pools_maps_e2e --test week94_llvm_workspace_e2e`

### 0.1.6-w5 — 다중 워드 `Tuple`/`Enum` 상자와 `Closure` descriptor 캡처 (`RFC-0025` 4단계)

- [x] **다중 워드 payload 상자 확장 (`Tuple`·`Enum`):** 상자의 크기와 payload 오프셋을 [`ValueLayouts::enum_box_layout`](../design/memory/value-layout.md)이 정하게 해, `Id<T>`·`Id<T>?`를 담은 튜플·enum·제네릭 enum·struct variant를 Cranelift, 실제 LLVM Release, WASM에서 지원한다. `Optional`/`Result`의 24바이트 상자 규칙은 그대로다.
  - 검증: [`memory_multiword_boxes_closures_e2e.rs`](../../crates/avocet-cli/tests/memory_multiword_boxes_closures_e2e.rs)(JIT, 슬롯 canary, Debug, LLVM Release fallback 0, Cranelift↔LLVM 혼합, WASM)
- [x] **중복된 오프셋 계산 제거:** 배치를 얻지 못할 때 필드 순번이나 이름으로 오프셋을 추정하던 Cranelift와 WASM의 경로를 없앴다. 이제 배치가 없으면 코드 생성 오류다. 추정이 틀려 잘못된 값을 내던 WASM 결함 두 가지(컴포넌트 경계의 좁은 필드, 이름이 같고 오프셋이 다른 필드)도 함께 고쳤다.
  - 검증: [`narrow_boundary.avo`](../../tests/wasm/narrow_boundary.avo)와 `wasm_emit.rs`의 단위 테스트
- [x] **`0.1.7` 선행 LLVM 미지원 해소:** LLVM Release가 `[Id<T>?]`의 모든 리스트 연산을 fallback 없이 하강한다([`schedule-0.1.7`](schedule-0.1.7.md#017-w1--lang-6-구조적-동등-비교)).
- [x] **클로저 캡처 `ValueDescriptorV1` 이관:** `CaptureSlot`을 descriptor 기반 [`ClosureEnvV1`](../design/codegen/function-values.md)으로 바꿔 `Id<T>`/`Id<T>?` 캡처를 허용하고, Cranelift·LLVM 오브젝트와 CLI 빌드 캐시의 식별자를 갱신했다. 15회 교대 측정에서 `> 3%` 회귀는 없고 클로저 생성은 약 36~44% 빨라졌다([측정 보고서](../reports/benchmarks/0.1.6-w5-boxes-closures-windows.md)).
  - 검증: `AVOCET_STRICT_ALLOC_AUDIT=1 AVOCET_TEST_REQUIRE_LLVM=1 cargo test --locked -p avocet-rt -p avocet-cli --test week88_function_storage_e2e --test week95_llvm_closures_ffi_e2e --test lang6_value_eq_functions_e2e --test lang6_llvm_eq_e2e`, Linux Nightly ASAN + LSan의 `avocet-rt` 전체 테스트와 [`verify-map-asan.py`](../../tools/verify-map-asan.py)(픽스처 3개 추가, 오류·누수 0건)
- 작업 중 발견했지만 해결하지 않은 문제는 [백로그의 결함](backlog.md#결함)과 [검증](backlog.md#검증)에 기록했다.

### 0.1.6-w6 — 스코프 한정 타입 프런트엔드 진단 및 명세 동기화 (`RFC-0025` 5단계)

- [x] **프런트엔드 진단 승격:** 옵션·`Result`·튜플·레코드·enum·컬렉션·제네릭 값 안의 스코프 한정 타입(`ffi.View<T>`, `ffi.PinGuard<T>`, `TaskHandle<T>`, `TaskScope`)을 백엔드 `E4017` 대신 프런트엔드에서 거부한다. FFI 타입은 `E6010`, 태스크 타입은 `E2044`이고 메시지에 중첩 경로를 넣는다. `ffi.Ptr<T>?`, `Id<T>?`, `TaskHandle<T?>`는 계속 허용한다.
  - 분류는 [`release_plan.rs`](../../crates/avocet-mir/src/release_plan.rs)의 `scoped_capability_kind`·`find_stored_scoped` 하나다. `ReleasePlan`은 같은 분류로 따로 거부한다(이중 거부 불변식 R7).
  - 본문 검사는 새 MIR 프런트엔드 패스 [`scoped_storage.rs`](../../crates/avocet-mir/src/scoped_storage.rs)가 맡는다. 매개변수·람다 매개변수, `let` 바인딩, 값을 담는 생성식을 검사하고 단형화 뒤에 다시 검사해 제네릭 우회를 막는다. 선언 검사는 기존 `ffi_safety.rs`(레코드·enum 필드와 반환 타입의 `ffi.PinGuard`)와 `async_lower.rs`(enum payload의 태스크 타입)에 더했다.
  - 기준 커밋과 비교하면 쓰이지 않는 선언과 WASM 빌드가 받아들이던 프로그램을 새로 거부한다([RFC-0025 Compatibility](../rfcs/0025-unified-value-storage-and-release.md#compatibility)).
  - 스코프 한정 타입을 네이티브 `E4017`의 예제로 쓰던 CLI·LSP·MCP 테스트는 여전히 네이티브 전용으로 거부되는 타입(`{u8: i64}`, `fn(u64) -> ()`)으로 바꾸거나 `E2044`를 기대하게 했다.
  - 검증: `cargo test --locked -p avocet-hir -p avocet-diag -p avocet-mir`(`scoped_storage_tests` 10건, `release_plan_tests`의 `front_end_storage_rule_and_release_plan_reject_the_same_types` 포함), `AVOCET_STRICT_ALLOC_AUDIT=1 AVOCET_TEST_REQUIRE_LLVM=1 cargo test --locked --workspace --no-fail-fast`(Linux, 152개 테스트 묶음 978건 통과, 무시 2건)
- [x] **명세·설계·지원표 동기화:** 영문·한국어 압축 명세(3장 규칙 8, 6.1·7.1, 금지 패턴; 명세 버전은 `w8`에서 올린다), [RFC-0025](../rfcs/0025-unified-value-storage-and-release.md), [ReleasePlan 설계](../design/memory/release-plan.md)·[아키텍처](../architecture/release-plan.md), [풀 설계](../design/memory/pool-and-handle.md), [값 표현](../design/codegen/value-representation.md), [타깃 지원표](../reference/target-support.md), [진단 코드](../reference/diagnostics.md), [백로그](backlog.md)를 구현과 맞췄다. [기술 부채](technical-debt.md)에는 관련 항목이 없어 바꾸지 않았다.
  - 검증: `cargo test --locked -p avocet-hir -p avocet-cli --test week85_check_build_parity_e2e --test week96_llvm_c_structs_e2e`; `python tools/check-docs.py`

### 0.1.6-w7 — 타입×위치 검증 행렬 확장, 메모리 안전성 감사 및 성능 측정

- [x] **타입×위치 검증 행렬 확장([RFC-0025 Verification](../rfcs/0025-unified-value-storage-and-release.md#verification)):** `0.1.5-w6`에서 이미 구축한 Map 검증 행렬([`collections_map_matrix_e2e.rs`](../../crates/avocet-cli/tests/collections_map_matrix_e2e.rs))을 재사용·확장해 나머지 9개 비-Map 위치(지역·매개변수·반환·필드·튜플·enum·리스트·풀·클로저 캡처) × 대표 타입의 행렬을 자동 검증하고, 모든 칸이 JIT·Debug·실제 LLVM Release에서 일치하거나 문서화된 사유로 `check`에서 거부됨을 확인한다.
  - [`memory_storage_matrix_e2e.rs`](../../crates/avocet-cli/tests/memory_storage_matrix_e2e.rs)가 54개 타입(18개 대표 타입과 그 옵션·`Result`) × 9개 위치 = 486칸을 생성한다. 모든 칸이 JIT(엄격 할당 감사)·Debug·LLVM Release에서 일치하고 거부되는 칸은 없다. LLVM Release는 모든 칸 함수를 직접 만든다.
  - 행렬이 찾은 결함: 열린 바인딩(`let out = none`)의 타입 추론([명세](../spec/avocet-spec.ko.md), [설계](../design/frontend/generics-and-type-inference.md)), LLVM `[()]` 원소 간격, `[bool]` `push` 폴백, `let m = {:}`의 `E4017`. 모두 고치고 회귀 픽스처로 고정했다.
- [x] **메모리 안전성 감사:** `0.1.5-w9`의 [`verify-map-asan.py`](../../tools/verify-map-asan.py) 인프라를 확장해 `Pool<Msg>` 100만 회 생성·해제 최대 메모리 무증가, `AVOCET_STRICT_ALLOC_AUDIT=1` 전체 회귀, Linux Nightly ASAN + LSan(`detect_leaks=1`) 및 LLVM `sanitize_address` 계측을 실행하고 감사 보고서를 작성한다.
  - 감사가 찾은 결함: `()` 타입 레코드·튜플 필드를 LLVM Release와 WASM이 한 워드로 저장해 이웃 필드를 덮거나 할당 끝을 넘었다(heap-buffer-overflow). 크기 0 필드는 저장하지 않도록 고쳤다([값 배치](../design/memory/value-layout.md), [LLVM 설계](../design/codegen/llvm.md)).
  - 결과: 엄격 할당 감사 전체 994개 통과, Nightly ASAN + LSan 222개 통과, LLVM `sanitize_address` 26·Cranelift canary 29·혼합 5개 통과, `Pool<Msg>` 1,000→1,000,000회 최대 메모리 증가 0 KiB. [감사 보고서](../reports/memory-audits/0.1.6-w7-value-storage-memory-safety.md)
- [x] **성능 기준선 측정:** Pool·List·Closure·`RFC-0023` 재사용 워크로드를 변경 전후 동일 Release 환경에서 15회 교대 측정하고 보고서에 기록한다.
  - `f31ad63`(`0.1.5-w10`) 대비 Linux 측정: 클로저는 10~32% 빨라졌고 풀·`[str]` 작업은 6~56% 느려졌다. 커밋별 분해로 `RFC-0023` 세대 검사(`dd67143`)와 코드 배치(`6d10d20`)를 원인으로 확인했고, `93b15f5`·`2f62b0d`의 Debug 회귀 원인은 후속 분석으로 남겼다([기술 부채](technical-debt.md)). [성능 보고서](../reports/benchmarks/0.1.6-w7-value-storage-linux.md)
  - 검증: `AVOCET_STRICT_ALLOC_AUDIT=1 AVOCET_TEST_REQUIRE_LLVM=1 cargo test --locked --workspace` 및 Linux ASAN/LSan 감사 스크립트

### 0.1.6-w8 — 통합 검증 및 `0.1.6` 릴리스 게이트

- [x] **Linux (`x86_64-unknown-linux-gnu`) 통합 검증 및 배포 아카이브 스모크:** 전체 워크스페이스 회귀(`AVOCET_STRICT_ALLOC_AUDIT=1 AVOCET_TEST_REQUIRE_LLVM=1 AVOCET_TEST_REQUIRE_NATIVE=1 INSTA_UPDATE=no`: 155개 스위트 1,011 통과, 0 실패, 2 무시), `cargo fmt --all -- --check`(6개 파일 정리), `cargo clippy --workspace --all-targets --all-features -- -D warnings`(0경고), `map_ownership_e2e --features map-counters`(6/6), `fmt_tests`(12/12), `fuzz_proptest --release`(4/4), `tools/proto-py`(12/12), `mcp-config.test.js`(3/3), `AVOCET_REQUIRE_WASMTIME=1` 6개 스위트(143/143), `tools/verify-map-asan.py`(LLVM `sanitize_address` 27/27, Cranelift canary 30/30, 혼합 5/5, `Pool<Msg>` 1M 최대 메모리 증가 0 KiB), `v0.1.5`(`f31ad63`) 대비 언어 기능 15회 교대 비교(`compare_releases.py` Linux 대응 포함, 18/18 일치·100% LLVM·`+3%` 초과 회귀 0건, [원시 JSON](../reports/benchmarks/0.1.6-w8-language-feature-comparison-linux.json)) 및 Linux 배포 아카이브 `--smoke`(`SHA-256: 5e7b9ab924a901b06f9cd003ec774c85fec6395bd5684106bc5219b6223f6341`)를 통과했다.
- [x] **Windows (`x86_64-pc-windows-msvc`) 통합 검증 및 배포 아카이브 스모크:** Windows 11(`rustc 1.100.1`, Clang `23.1.7`, MSYS2 UCRT64 GCC `16.2.0`, `wasmtime 51.0.2`, Python `3.13.3`/`wasmtime 51.0.0`, Node.js `v24.22.3`)에서 전체 워크스페이스 회귀(`AVOCET_STRICT_ALLOC_AUDIT=1 AVOCET_TEST_REQUIRE_LLVM=1 AVOCET_TEST_REQUIRE_NATIVE=1 INSTA_UPDATE=no`: 155개 스위트 1,005 통과, 0 실패, 2 무시), `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets --all-features -- -D warnings`(0경고), `map_ownership_e2e --features map-counters`(6/6), `fmt_tests`(12/12), `fuzz_proptest --release`(4/4), `tools/proto-py`(12/12), `mcp-config.test.js`(3/3), `AVOCET_REQUIRE_WASMTIME=1` 6개 스위트(143/143), `v0.1.5`(`f31ad63`) 대비 15회 교대 비교(언어 기능 18/18 일치·100% LLVM·짝 비교 `+3%` 초과 회귀 0건 [원시 JSON](../reports/benchmarks/0.1.6-w8-language-feature-comparison-windows.json), 값 저장 LLVM Release 9건 전원 개선 −3.0%~−49.2%·`list_nested` 신규 LLVM 1/1 [원시 JSON](../reports/benchmarks/0.1.6-w8-value-storage-windows.json)), Windows 배포 ZIP 스모크(`SHA-256: da0450e32082f01a19d25627fdb5329276307c436dd53b3906859e85b00f0120`) 및 `tools/check-docs.py`(282개 문서 0건)를 통과했다.
- [x] **릴리스 아티팩트 및 게이트 기록:** 버전 `0.1.6`(`Cargo.toml`·`Cargo.lock`·VS Code 확장), 압축 명세 `v0.4.20`/`v0.4.20-ko`, `CHANGELOG.md`, `docs/guides/installation.md`, `README.md`, `ADR-0025`(`implementation: complete`), [v0.1.6 릴리스 문서](releases/v0.1.6.md), [v0.1.6 릴리스 게이트](../reports/release-validation/v0.1.6-release-gate.md)를 작성했다. `python tools/check-docs.py`에서 `0.1.6` 관련 문서 문제는 0건이다.
- [ ] **ARM64 Linux (`aarch64-unknown-linux-gnu`) 배포 아카이브 스모크:** 아카이브와 체크섬은 배포했지만 ARM64·RISC-V 아카이브는 교차 빌드라 `release.yml`이 실행하지 않는다.
- [ ] **RISC-V Linux (`riscv64gc-unknown-linux-gnu`) 배포 아카이브 스모크:** ARM64와 같다.
- [x] **macOS (`aarch64-apple-darwin`) 통합 검증 및 배포 아카이브 스모크:** 원격 CI(`ci.yml`, `release.yml`)에서 전체 테스트와 아카이브·체크섬·스모크를 확인했다([0.1.6 릴리스](releases/v0.1.6.md)).
- [x] **원격 CI 게이트·VS Code VSIX 패키징 및 `v0.1.6` 태그 발행:** 태그 커밋의 원격 CI(`ci.yml`, `release.yml`) 전체 통과, VS Code VSIX 패키징과 `v0.1.6` 태그 발행.

## Acceptance Criteria

- [x] `technical-debt.md`의 LLVM 좁은 정수 튜플 필드 오독, 중첩 상자 리스트(`[[(i64, str)]]`, `[[i64?]]`) 해제 불가, `callback.rs` 트랩 정보 누적, `u64` 변환 부채 및 `2026-12-23-equality-operand-typing.md` Hotfix가 회귀 테스트와 함께 해결된다.
- [x] [RFC-0023](../rfcs/0023-pool-id-identity-stability-and-generation-exhaustion.md)의 `Retired` slot 및 `E3026` 검증 항목이 통과한다.
- [x] [RFC-0025](../rfcs/0025-unified-value-storage-and-release.md)가 승인되고 Verification의 타입×위치 행렬, `Pool<Msg>` 1M 메모리 무증가, Cranelift/LLVM 단일 분류 및 성능 기준선이 검증된다(후속 [값 저장 성능 hotfix](../hotfix/completed/2026-12-25-value-storage-performance-regressions.md) 및 [고정 객체 해제 hotfix](../hotfix/completed/2026-12-25-pinned-object-release.md) 포함).
- [x] 영문·한국어 명세(`v0.4.20`/`v0.4.20-ko`), 설계 문서, [타깃 지원표](../reference/target-support.md), [기술 부채](technical-debt.md), [백로그](backlog.md)가 구현과 일치하고 `tools/check-docs.py` 검사를 통과한다.
- [x] Linux (`x86_64-unknown-linux-gnu`) 로컬 [공통 릴리스 기준](../quality/release-criteria.md)과 배포 아카이브 스모크를 통과한다.
- [x] Windows (`x86_64-pc-windows-msvc`) 로컬 [공통 릴리스 기준](../quality/release-criteria.md)과 배포 아카이브 스모크를 통과한다.
- [x] 미확인 항목(ARM64/RISC-V Linux·macOS 아카이브 스모크, 원격 CI, VSIX, `v0.1.6` 태그 발행)은 [v0.1.6 릴리스 게이트](../reports/release-validation/v0.1.6-release-gate.md#미확인-항목)에 이유와 후속 작업을 명시하고 완료로 표시하지 않았다.

## Status

`0.1.6-w1`~`0.1.6-w8`(후속 [성능 hotfix](../hotfix/completed/2026-12-25-value-storage-performance-regressions.md)·[고정 객체 해제 hotfix](../hotfix/completed/2026-12-25-pinned-object-release.md)·얕은 고정 명세 보완·MCP Salsa 캐시 검증 포함)의 구현과 로컬 Linux·Windows 통합 게이트 및 배포 아카이브 스모크를 모두 완료했다. 근거는 [v0.1.6 릴리스 게이트](../reports/release-validation/v0.1.6-release-gate.md)와 [v0.1.6 릴리스 문서](releases/v0.1.6.md)에 연결했다. `v0.1.6`을 2026-12-25에 배포했다. 원격 CI, macOS 아카이브 스모크와 VSIX 패키징을 통과했고 ARM64·RISC-V 아카이브는 실행하지 않았다.
