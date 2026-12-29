# 0.1.5 주간 일정 — LANG-7 공통 Map 구현

## Objective

[RFC-0008](../rfcs/0008-generic-map-value-storage.md)의 범용 Map 값 저장 계약을 기반으로 HIR/MIR, Cranelift, LLVM 및 Runtime의 Map 구현을 공통화하고, 혼합 실행·메모리 안전성·성능을 검증한다. 자료형별 개별 저장 분기를 제거하고 공통 Value Layout과 소유권 계획을 통해 새로운 값 타입을 구조적으로 지원한다. 공통 값 계약, 런타임과 Cranelift 연결의 기반은 [0.1.4 일정](schedule-0.1.4.md)의 w2~w3에 있으며, patch 범위와 완료 조건은 [0.1 마일스톤](milestone-0.1.md#015--공통-map-구현)에 둔다.

0.1.4 다음에 바로 진행하도록 0.1.6에서 앞당겼다. 0.1.4가 알려진 문제로 둔 Map 삽입·조회 성능 회귀([릴리스 게이트](../reports/release-validation/v0.1.4-release-gate.md), 정수 키 +70~74%, 문자열 키 +24~42%)를 이 patch의 성능 검증(`0.1.5-w8`)에서 해소한다.

### 작업 순서 및 설계 단계 대응

[공통 Map 구현 설계](../design/memory/common-map-implementation.md)의 단계(`S0`~`S6`)를 구현·검증 단위로 세분해 `0.1.5-w1`~`w9`에 배치하고, 최종 통합 검증 및 릴리스 게이트를 `0.1.5-w10`에 둔다.

| 작업 | 설계 단계 | 핵심 범위 | 선행 조건 |
| --- | --- | --- | --- |
| `0.1.5-w1` | S0 | 저장 표현 통일 및 P1·P2 정확성 결함 수정 | — |
| `0.1.5-w2` | S1 | 공통 `MapValuePlan`, 소유권 분류, 지원 판정 단일화(P3·P4) | `w1`, 설계 결정 D1 |
| `0.1.5-w3` | S2 | 공통 Map 연산·descriptor 재사용·백엔드 lowering 통합 | `w2` |
| `0.1.5-w4` | S3 | Runtime 저장소 개선(≤40B 엔트리, 할당 없는 문자열 조회) | `w1`, 설계 결정 D4 (`w2`·`w3`과 병렬 가능) |
| `0.1.5-w5` | S4 | 다중 워드 payload 상자 및 `Id<T>??` 중첩 Optional 지원 | `w2`, 설계 결정 D2 (RFC-0025 승인 의존) |
| `0.1.5-w6` | S5-1 | 대표 타입·연산 검증 행렬 및 혼합 실행 검증 자동화 | `w1`부터 점진 구축, `w3`·`w5` 이후 마감 |
| `0.1.5-w7` | S5-2 | 소유권 계측, 속성·차등 테스트 및 실패 주입 | `w4`, `w6` (런타임 속성 테스트는 `w4`와 병렬 가능) |
| `0.1.5-w8` | S6-1 | PERF-5 벤치마크·메모리 효율 측정 및 회귀 해소 | `w3`, `w4`, 설계 결정 D3 |
| `0.1.5-w9` | S6-2 | 엄격 할당 감사·ASAN/LSan 및 명세·설계·보고서 동기화 | `w6`~`w8` |
| `0.1.5-w10` | 통합 게이트 | Linux·Windows 통합 검증 및 LANG-7 릴리스 게이트 | `w1`~`w9` |

## Related Documents

- [0.1 마일스톤](milestone-0.1.md) · [RFC-0001](../rfcs/0001-memory-mvs-perceus.md) · [RFC-0008](../rfcs/0008-generic-map-value-storage.md) · [RFC-0018](../rfcs/0018-common-iteration-design.md) · [RFC-0019](../rfcs/0019-structural-value-comparison.md) · [RFC-0023](../rfcs/0023-pool-id-identity-stability-and-generation-exhaustion.md) · [RFC-0025](../rfcs/0025-unified-value-storage-and-release.md)
- [ADR-0006](../adr/0006-common-value-layout.md) · [ADR-0018](../adr/0018-generic-map-value-storage.md)
- [Map 값 저장 설계](../design/memory/generic-map-value-storage.md) · [공통 Map 구현 설계](../design/memory/common-map-implementation.md) · [공통 Value Layout](../design/memory/value-layout.md)
- [메모리 안전성](../quality/memory-safety.md) · [백엔드 일치](../quality/backend-parity.md) · [성능 목표](../quality/performance-targets.md)
- [릴리스 기준](../quality/release-criteria.md)과 [릴리스 절차](../guides/contributing/release-process.md)

## 선행 구현 및 기준선 확보

0.1.4-w9에서 이관한 선행 구현 및 기준선이다. 아래 항목은 공통 Map 구현을 위한 선행 성과이며, 새로운 공통 아키텍처의 완료 또는 전체 타입·연산 행렬의 통과를 의미하지 않는다.

- [x] **범용 Map Runtime ABI:** `ValueDescriptorV1`과 상태 반환형 `avocet_map_*_v1` 함수군을 구현했다. 값의 크기·정렬, typed clone/drop callback, raw move, 초기화 상태 및 실패 시 소유권 처리의 기반을 확보했다.
- [x] **LLVM descriptor 기반 구현:** concrete `ValueLayouts`의 크기·정렬과 typed release layout을 이용한 LLVM descriptor 상수 생성 및 callback 연결을 구현했다. 키 분류를 `MapKeyKind`로 분리하고 descriptor/callback의 프로그램 또는 JIT session 수명 계약을 확립했다.
- [x] **스칼라 및 Optional 값:** `i64`, `bool`, `f32`, `f64`, `str?` Map의 생성·조회·대입·삭제·COW·해제에 대한 기존 회귀를 확보했다.
- [x] **복합 값:** direct/optional Record, Tuple, Result, Enum, `List<str>`, nested Map의 일부 연산을 strict JIT allocation audit 및 실제 LLVM Release에서 검증했다.
- [x] **다중 워드 값:** 16-byte trivial `Id<T>`와 niche `Id<T>?`의 Map 저장 및 조회를 구현하고 direct `Id<T>`의 remove/COW/drop을 검증했다. `Id<T>??` 결과 생성은 미지원 상태다.
- [x] **소유권 처리:** owned record lookup의 임시값 해제 및 참조 필드 retain, Runtime descriptor의 clone/drop/COW 횟수와 Inline16 값의 추가 payload allocation 부재를 검증했다.
- [x] **혼합 실행 기반:** 함수 및 3-package workspace에서 스칼라·Tuple·nested Map의 Cranelift/LLVM 양방향 전달·변경·COW·해제를 검증했다. 기존 workspace의 LLVM 선택 결과는 module 2/3, function 11/13이다. 전체 혼합 경계의 정확한 소유권 처리 횟수는 미검증이다.
- [x] **기존 지원 판정:** native Map 미지원 타입의 `check`·`run`·`build` 진단 일치와 WASM Map 순회·enumerate의 source span `E4017` 회귀를 확보했다.
- [x] **성능 기준선:** Linux 동일 호스트에서 insert/lookup 및 순수 lookup workload를 각각 30회 교대 측정했다. 순수 lookup 중앙값 변화는 100k +0.8%, 1m +0.9%다.
- [x] **메모리 안전성 기준선:** Linux nightly ASAN과 strict allocation audit에서 기존 Map 관련 회귀를 검증했다. LLVM 생성 코드 자체의 ASAN 계측, LSan 및 Windows 전체 검증은 미완료다.

## Tasks

### 0.1.5-w1 — 저장 표현 통일 및 정확성 결함 수정 (S0)

- [x] **공통 저장 레이아웃:** Cranelift, LLVM, Runtime 및 JSON Map 생성 경로가 동일한 `ValueLayouts` 저장 크기·정렬 계약을 따르도록 수정한다. 레지스터 표현과 메모리 표현을 명확히 분리하고 `bool`은 1-byte, `f32`는 4-byte 저장 표현을 사용한다.
- [x] **혼합 실행 정확성 결함(P1):** LLVM에서 생성한 `bool` Map의 `false`를 Cranelift에서 `true`로 읽는 문제와 반대 방향의 `bool`·`f32` 조회 실패를 수정한다.
- [x] **JSON 호환성 결함(P2):** `json.decode<{str: bool}>` 등 JSON에서 생성한 Map과 LLVM Map의 descriptor 불일치를 제거한다. 기존 JSON 지원 타입 및 직렬화 계약은 유지한다.
- [x] 기존 legacy scalar descriptor와 고정 8/8 크기·정렬 가정에 의존하는 경로를 조사하고 공통 저장 표현으로 전환한다.
- [x] 함수 및 모듈 단위 양방향 혼합 실행, 초기화되지 않은 바이트를 검출하기 위한 슬롯 오염 테스트, JSON Map 조회 회귀를 추가한다.
- [x] 저장 표현 변경 이전에 생성된 오브젝트가 persistent object cache에서 재사용되지 않도록 캐시 호환성 및 무효화를 검증한다.
- [x] 기존 스칼라 Map 성능 기준선과 비교하여 정확성 수정으로 인한 성능 회귀를 확인한다. [Windows LLVM Release 30회 비교](../reports/benchmarks/0.1.5-w1-map-scalar-windows.md)는 정수 삽입·조회에 한정한다.

검증 근거: [`map_narrow_mixed.avo`](../../tests/llvm_values/map_narrow_mixed.avo)와 [`map_narrow_mixed` 작업공간](../../tests/workspaces/map_narrow_mixed/Avocet.toml)은 `bool`·`f32`를 함수 및 모듈 경계 양방향으로 전달한다. [`map_narrow_json.avo`](../../tests/llvm_values/map_narrow_json.avo)는 JSON `bool`·`f32`·`unit`과 `get`·`remove`·대입을 검사한다. 각각의 CLI 회귀는 실제 LLVM 함수 선택과 JIT 엄격 할당 감사를 확인한다. [`values.rs`](../../runtime/avocet-rt/src/values.rs)의 슬롯 오염 검사와 [`llvm_workspace_records_e2e.rs`](../../crates/avocet-cli/tests/llvm_workspace_records_e2e.rs)의 이전 캐시 팩 재사용 거부 검사를 함께 사용한다.

### 0.1.5-w2 — 공통 MapValuePlan 및 소유권 분류 (S1)

- [x] **공통 저장 계획:** concrete 타입의 `MemoryLayout`, `ValueRepresentation`, typed release 계획을 포함하는 `MapValuePlan`을 MIR에 도입한다. [구현](../../crates/avocet-mir/src/map_value.rs) · [계획 단위 테스트](../../crates/avocet-mir/tests/map_value_plan_tests.rs)
- [x] `ValueLayouts`를 값의 크기·정렬·필드 오프셋·저장 표현에 대한 단일 기준으로 사용한다. Map 전용 레이아웃 계산 및 타입 이름 기반 예외 처리를 제거한다.
- [x] **공통 소유권 분류:** trivial, runtime-managed, boxed product/variant, List 등 구조적 소유권 분류를 도입하고 clone/drop callback 생성에 활용한다.
- [x] Record, Tuple, Enum, Optional, Result, List, Map, Id 및 제네릭 구체화 타입의 저장 가능 여부를 구조적 레이아웃과 소유권 계획으로 판단한다.
- [x] 재귀 타입의 계획이 무한히 확장되지 않도록 타입 식별자 기반 참조 및 계획 재사용 구조를 적용한다. [재귀·확장 거부 테스트](../../crates/avocet-mir/tests/map_value_plan_tests.rs)
- [x] Cranelift와 LLVM의 `map_value_supported`, `map_optional_described`, `map_inline_layout`, `map_value_layout` 등 중복 분류를 공통 계획으로 전환하고 불필요한 기존 분류를 제거한다.
- [x] **지원 판정 단일화:** `check`, `run`, `build`, Cranelift 및 LLVM이 동일한 계획과 미지원 사유를 사용하도록 한다.
- [x] `check` 통과 후 callback 생성 또는 lowering에서 실패하는 `time.Duration`, `Gen<i64>?`, nested List 등의 결함(P3)을 수정한다.
- [x] 필드 표현식 등 일반적인 키 표현식을 사용하는 Map 인덱스 대입 결함(P4)을 수정한다.
- [x] 기존 지원 타입의 지원 범위가 축소되지 않도록 회귀를 추가하고, 미지원 타입은 정확한 source span과 구조적 거부 사유를 포함하는 `E4017`을 반환하도록 한다.
- [x] RFC-0025의 공통 값 저장·해제 계획과 호환되는 구조를 유지하되, 승인되지 않은 언어 전체의 저장 표현 변경은 적용하지 않는다.

검증 근거: [`map_value.rs`](../../crates/avocet-mir/src/map_value.rs)의 계획을 Cranelift의 지원 판정·callback 생성과 LLVM의 descriptor 생성이 함께 사용하므로 `check`·`run`·`build`가 같은 미지원 사유를 표시한다. LLVM이 표현하지 못하는 계획은 함수 단위로 Cranelift가 처리한다. [`llvm_pools_and_maps_e2e.rs`](../../crates/avocet-cli/tests/llvm_pools_and_maps_e2e.rs)의 `maps_store_duration_and_nested_string_lists`, `map_optional_generic_record_uses_a_concrete_release_plan`, `map_list_of_variable_sized_enum_values_releases_snapshots`는 P3 사례, `map_assignment_accepts_field_expression_keys`는 필드·리스트 원소 필드·Map 조회 키의 P4 사례, `narrow_integer_map_get_and_remove_match_storage_layout`은 좁은 정수의 조회·삭제·대입, `unsupported_map_value_reports_its_structural_reason`은 세 명령의 `E4017` 위치와 구조적 사유를 확인한다. 각 회귀는 JIT 엄격 할당 감사, Debug, 실제 LLVM Release 실행을 포함하며 `AVOCET_TEST_REQUIRE_LLVM=1`로 실행했다. 다중 워드 태그 payload는 `w5`까지 미지원이다. 검증 중 두 결함을 함께 고쳤다. FBIP가 `values[key.value] = v`의 키 피연산자를 읽기로 보지 않아 `key`를 먼저 재사용하던 문제는 [`perceus_fbip_tests.rs`](../../crates/avocet-mir/tests/perceus_fbip_tests.rs)에서, LLVM의 Map 직접 조회가 `u8` 등 부호 없는 좁은 정수를 부호 확장하던 문제는 위 좁은 정수 회귀에서 확인한다. w2 이전의 미지원 진단을 고정하던 `optional_time_values_e2e.rs`, `week85_check_build_parity_e2e.rs`, `week88_function_storage_e2e.rs`, `remediation_r1_e2e.rs`의 사례는 실행 검증 또는 아직 미지원인 `Id<T>??` 진단으로 바꿨다.

### 0.1.5-w3 — 공통 Map 연산 및 백엔드 lowering 통합 (S2)

- [x] **공통 descriptor 생성:** `MapValuePlan`을 이용해 Cranelift와 LLVM이 동일한 저장 크기·정렬·소유권 동작을 갖는 `ValueDescriptorV1`을 생성하도록 한다.
- [x] descriptor 및 typed callback을 `(concrete type, ABI version)` 단위로 모듈 내에서 재사용하고 Map 리터럴마다 중복 생성하지 않도록 한다.
- [x] trivial 값은 null clone/drop callback을 사용하고, 관리 값은 공통 소유권 계획에서 callback을 생성한다.
- [x] **공통 생성·삽입 경로:** Map 생성, 리터럴 초기화, 인덱스 대입 및 중복 키 교체를 공통 v1 ABI와 typed storage 경로로 통합한다.
- [x] **공통 읽기·삭제 경로:** 인덱스 조회, `get`, `remove`가 동일한 레이아웃 기반 결과 슬롯 및 typed load/store 경로를 사용하도록 한다.
- [x] `get`과 `remove`의 Optional 결과 생성을 공통 `make_some` 경로로 통합하고 키 부재, 저장된 `none`, 저장된 실제 값을 구분한다.
- [x] `contains`, `keys`, `len`, COW 및 drop이 공통 Runtime 계약을 사용하도록 정리한다.
- [x] LLVM COW를 상태 반환형 `avocet_map_cow_owned_v1` 경로로 전환하고 복사 실패 및 소비 입력 정리 계약을 검증한다.
- [x] 기존 Map 순회 및 구조적 동등 비교가 RFC-0018과 RFC-0019의 계약을 유지하도록 회귀를 검증한다. 순회 및 비교 알고리즘의 재설계는 이번 작업에 포함하지 않는다.
- [x] legacy Map 함수와 타입별 descriptor factory의 호출자를 제거하고, 호환성 및 캐시 이관 계약에 따라 불필요한 이전 ABI를 정리한다.
- [x] **백엔드 일치:** 동일 concrete 타입의 size, align, callback 유무 및 소유권 동작이 Cranelift와 LLVM에서 일치하는지 검증한다.
- [x] 실제 LLVM IR의 v1 ABI 호출, descriptor/callback 중복 제거 및 함수별 LLVM 선택을 검사한다. Cranelift fallback을 LLVM 구현 완료로 간주하지 않는다.

검증 근거: Cranelift는 [`jit_ownership.rs`](../../crates/avocet-codegen-cranelift/src/support/ownership.rs)의 모듈 수명 `MapDescriptorCache`로 `(구체 타입, ABI 버전 1)`별 읽기 전용 `ValueDescriptorV1` 데이터 객체와 관리형 callback(공유 포인터 clone 1개 + 타입별 drop 1개)을 재사용하고 trivial 값은 callback을 생성하지 않는다(`map_descriptor_cache_reuses_descriptors_and_callbacks_per_concrete_type`). Cranelift [`jit.rs`](../../crates/avocet-codegen-cranelift/src/map_ops.rs)는 `emit_map_insert_owned`·`emit_map_read`·`emit_map_make_some`으로 생성·대입·`[]`·`get`·`remove`를 통합했다. LLVM은 `value_llvm_ty` 문자열 표를 `MlirAttr::Type`과 `MapValuePlan`의 `value_size`/`value_align`으로 대체하고 [`llvm_lower.rs`](../../crates/avocet-codegen-mlir/src/llvm_lower.rs)의 `emit_map_insert_owned`·`emit_map_read`·`emit_map_make_some`(0바이트 `unit` 슬롯 안전 처리 포함)으로 통합했으며, Map COW를 `avocet_map_cow_owned_v1`로 전환했다. 런타임 [`values.rs`](../../runtime/avocet-rt/src/values.rs)와 [`core.rs`](../../runtime/avocet-rt/src/core.rs)에서 `avocet_map_new/insert/get/copy/drop`, `avocet_cow_map`, `avocet_value_descriptor_v1_for_*`를 제거하고, `v1_cow_cleans_partial_copy_and_consumes_owned_input_on_clone_failure`와 `CORE_FNS` 서명·부재 검증을 추가했다. 오브젝트 캐시 식별자를 갱신하고 [`object_cache.rs`](../../crates/avocet-codegen-cranelift/src/object_cache.rs) 및 [`llvm_workspace_records_e2e.rs`](../../crates/avocet-cli/tests/llvm_workspace_records_e2e.rs)의 `old_map_layout_workspace_caches_are_rebuilt`로 이전 캐시 무효화를 확인했다. [`llvm_pools_and_maps_e2e.rs`](../../crates/avocet-cli/tests/llvm_pools_and_maps_e2e.rs)의 `cranelift_and_llvm_map_descriptors_match_across_concrete_types`는 32개 구체 타입의 두 백엔드 descriptor 일치를 확인하고, `llvm_map_v1_unifies_descriptors_cow_and_eliminates_legacy_calls`는 JIT 엄격 할당 감사, Debug, 실제 LLVM Release(`3/3` 함수 선택) 및 LLVM IR의 v1 호출·`avocet_map_cow_owned_v1`·descriptor/callback 중복 제거·레거시 심볼 부재·`unit` Map 연산을 검증한다. 기존 Map 순회(RFC-0018), 구조적 동등 비교([`language_structural_equality_llvm_e2e.rs`](../../crates/avocet-cli/tests/language_structural_equality_llvm_e2e.rs), RFC-0019), JSON([`stdlib_json_e2e.rs`](../../crates/avocet-cli/tests/stdlib_json_e2e.rs)), 혼합 워크스페이스 회귀를 `AVOCET_TEST_REQUIRE_LLVM=1`로 통과했다.

### 0.1.5-w4 — Runtime Map 저장소 및 메모리 효율 개선 (S3)

- [x] **Descriptor 단일 저장:** 엔트리마다 저장되는 `ValueDescriptorV1`을 Map 객체당 하나로 통합한다.
- [x] `NativeMap`, `SlotStorage`, `OwnedSlot` 등의 책임을 분리하고 초기화 상태 및 typed drop의 단일 소유자를 명확히 한다.
- [x] Map 내부 슬롯은 초기화된 값만 보유하고, Map 외부 임시 슬롯은 명시적인 초기화 상태와 descriptor를 이용해 관리하도록 한다.
- [x] ZST, 좁은 trivial 값, 한 워드 값, 두 워드 값 및 Indirect 값에 대한 공통 저장 정책을 적용한다.
- [x] 16-byte 이하 trivial 값은 별도의 값별 힙 할당, clone/drop callback 호출 및 RC 연산 없이 저장한다.
- [x] **엔트리 메모리 축소:** 64-bit 환경에서 기존 88-byte 엔트리를 40-byte 이하로 축소하는 설계를 구현하고 실제 `size_of`, 테이블 용량 및 원소당 메모리 사용량을 측정한다.
- [x] Inline8과 Inline16을 별도로 유지할 필요가 있는지 실제 메모리·캐시·실행 성능을 측정하여 결정한다.
- [x] **할당 없는 문자열 키 조회:** `get`, `contains`, `remove`가 임시 소유 문자열 키를 만들지 않고 borrowed key lookup을 사용하도록 한다.
- [x] 중복 문자열 키 교체, HashMap 재배치, 부분 복사 실패, 중첩 Map 해제 및 deferred drop에서 소유권 누락과 중복 해제가 발생하지 않도록 한다.
- [x] 독점 Map의 변경에는 불필요한 COW가 없고 공유 Map의 변경에서만 필요한 복제가 수행되는지 검증한다.
- [x] 기존 `ValueDescriptorV1` ABI와 공개 Map API를 유지한다.

검증 근거: [`values.rs`](../../runtime/avocet-rt/src/values.rs)에서 `ValueDescriptorV1`을 `NativeMap`당 하나로 통합하고 `RawSlot` (`ZeroSizedSlot`·`Inline8Slot`·`Inline16Slot`·`IndirectSlot`), RAII `OwnedSlot`, Map 단위 `MapTable`(스칼라 `u64` / 문자열 `Box<[u8]>`)로 책임을 분리했다. 64-bit 엔트리 `size_of`는 `(u64, ZeroSized/Inline8/Inline16/Indirect)`가 각각 8·16·24·16B, `(Box<[u8]>, ZeroSized/Inline8/Inline16/Indirect)`가 16·24·32·24B로 모두 40B 이하이다(`entry_sizes_fit_within_the_40_byte_budget_on_64_bit`). 전역 계수 할당기 통합 테스트 [`rt_map_storage_tests.rs`](../../runtime/avocet-rt/tests/rt_map_storage_tests.rs)에서 문자열 키의 `get`·`contains`·`remove`·`lookup_borrowed` 및 중복 키 교체의 힙 할당 0회(`string_key_get_contains_remove_and_duplicate_replace_make_zero_allocations`)와 8개 레이아웃 × 2종 키의 128케이스 `proptest` 참조 모델 일치(`map_operations_match_reference_model_across_all_storage_policies`)를 검증했다. Windows x64 `--release` 실측(`measure_1m_memory_and_inline8_vs_inline16_throughput`, n=1,000,000)에서 `Inline8`(16B 엔트리)은 `cap=1,835,008`, `35.65 B/entry`(기존 186.7 B/entry 대비 −80.9%), `insert=93.95ns`, `get=106.64ns`, `copy=55.64ms`, `drop=3.26ms`였고 `Inline16`(24B 엔트리)은 `52.43 B/entry`, `insert=107.89ns`, `get=132.66ns`, `copy=64.54ms`, `drop=3.77ms`로 측정되어 `Inline8` 분리가 메모리 32.0% 절감 및 1M 조회 19.6% 개선을 제공함을 확인했다. 20B 문자열 키 100k 조회는 `get=78.09ns`, `borrowed=48.32ns`, `contains=59.17ns` 모두 할당 0회다. 독점 COW 무복사(`unique_map_cow_returns_original_without_cloning_or_allocating`), Indirect 교체·삭제·재배치·부분 복사 실패 정리(`indirect_values_handle_replace_remove_rehash_and_partial_copy_failure`), 중첩 Map과 deferred drop 재진입 해제(`nested_map_and_deferred_drop_reentrancy_release_every_entry_once`) 및 `avocet-rt` 전체(95개)와 CLI E2E(`AVOCET_TEST_REQUIRE_LLVM=1`) 회귀를 통과했다.

### 0.1.5-w5 — 다중 워드 payload 및 중첩 Optional 지원 (S4)

- [x] **공통 상자 표현 변경 승인:** RFC-0025 또는 승인된 관련 설계에서 두 워드 payload의 저장·해제 계약을 확정한다. 승인 전에는 언어 전체의 tagged box 표현을 변경하지 않는다. (D2 부분 승인: RFC-0025 §2 중 `Optional`·`Result` 2-word payload 상자만 승인하고 Tuple·Enum·Closure 다중 워드 payload는 후속 작업으로 유지.)
- [x] 기존 한 워드 payload에 고정된 tagged box 생성·읽기·해제 경로를 실제 payload 크기와 정렬에 기반한 구조적 레이아웃으로 확장한다.
- [x] `Id<T>?`를 payload로 갖는 `Id<T>??`의 표현을 지원하고 기존 16-byte tagged box의 표현과 성능을 유지한다.
- [x] Map과 무관한 `Option<Id<T>?>`의 생성, 패턴 매칭, 복제, 이동, 해제 및 동등 비교를 검증한다.
- [x] `Id<T>?` Map의 `get`과 `remove`가 `none`, `Some(none)`, `Some(Some(id))`를 정확히 구분하도록 한다.
- [x] 다중 워드 payload의 clone/drop, 활성 variant 처리, FBIP 재사용 크기 조건 및 캐시 호환성을 검증한다.
- [x] `Result`의 다중 워드 payload는 승인된 범위에 따라 지원하고, Tuple·Enum·Closure의 추가 확장은 RFC-0025에서 정한 범위에 따른다.
- [x] Map 밖에서도 지원되지 않는 복합 값 표현은 Map 전용 예외로 구현하지 않는다. 언어 공통 값 표현의 제한으로 관리한다.
- [x] S4가 승인되지 않거나 0.1.5 범위에서 제외되는 경우 해당 타입의 미지원 진단, 후속 마일스톤 및 0.1.5 완료 조건 변경을 명시적으로 승인받는다. (D2 승인으로 구현 완료; 미승인 다중 워드 enum payload는 `E4017` 유지.)

검증 근거: [`value_layout.rs`](../../crates/avocet-hir/src/value_layout.rs)에 공통 `ValueLayouts::tagged_box_size` (`8 + round_up(max_payload, 8)`, 정렬 8: 0..=8B는 16B, 9..=16B는 24B)를 도입하고 [`map_value.rs`](../../crates/avocet-mir/src/map_value.rs)에서 `Optional`/`Result`만 최대 16B payload를 허용하고 enum은 기존 1-word 제한을 유지했다([`map_value_plan_tests.rs`](../../crates/avocet-mir/tests/map_value_plan_tests.rs)). Cranelift([`jit.rs`](../../crates/avocet-codegen-cranelift/src/map_ops.rs)·[`jit_ownership.rs`](../../crates/avocet-codegen-cranelift/src/support/ownership.rs))와 LLVM([`lower.rs`](../../crates/avocet-codegen-mlir/src/lower.rs)·[`native_release.rs`](../../crates/avocet-codegen-mlir/src/native_release.rs)·[`llvm_lower.rs`](../../crates/avocet-codegen-mlir/src/llvm_lower.rs))은 1-word 상자의 `avocet_tagged_new1`(16B) 경로를 유지하고 2-word 상자에만 `avocet_tagged_alloc(tag, 2)`(24B)와 크기 24 해제를 사용한다(`O#id(24;k)` / `X#id(24;ok;err)` release layout, 16B↔24B `Result` `?` 전파 재박싱, niche `VariantField` 단축 경로, `[Id<T>?]` `.pop()`/`.remove()` 포함). 오브젝트 캐시 식별자를 `avocet-cranelift-functions-tagged-box-v4`와 `avocet-llvm-object-v5-tagged-box`로 갱신하고 [`object_cache.rs`](../../crates/avocet-codegen-cranelift/src/object_cache.rs) 및 [`llvm_workspace_records_e2e.rs`](../../crates/avocet-cli/tests/llvm_workspace_records_e2e.rs)의 `old_map_layout_workspace_caches_are_rebuilt`로 이전 캐시 무효화를 확인했다. [`llvm_pools_and_maps_e2e.rs`](../../crates/avocet-cli/tests/llvm_pools_and_maps_e2e.rs)의 `nested_optional_id_map_get_and_remove_distinguish_all_three_states`는 `{i64: Id<Item>?}`·`{str: Id<Item>?}`의 `none`/`Some(none)`/`Some(Some(id))` 구분·COW·IR(`@avocet_tagged_alloc(i64 1, i64 2)`, `i64 24, i64 8`, 1-word `@avocet_tagged_new1`)을, `two_word_optional_and_result_boxes_work_across_jit_debug_and_llvm_release`는 Map 외부의 `(Id<Item>?)?`·`((Id<Item>?)?)?`·`Result<Id<Item>, str>`·`Result<str, Id<Item>>`·`Result<Id<Item>?, str>` 생성·패턴 매칭·동등 비교·16B↔24B `?` 전파·FBIP 레코드·튜플·리스트·Map 및 Cranelift↔LLVM 양방향 혼합 경계(`16/19` LLVM)를 JIT 엄격 할당 감사(`AVOCET_STRICT_ALLOC_AUDIT=1`), Debug, 실제 LLVM Release(`AVOCET_TEST_REQUIRE_LLVM=1`)로 검증했다. `multi_word_enum_payload_still_reports_e4017` 및 [`cli_check_build_parity_e2e.rs`](../../crates/avocet-cli/tests/cli_check_build_parity_e2e.rs)·[`language_function_value_storage_e2e.rs`](../../crates/avocet-cli/tests/language_function_value_storage_e2e.rs)는 미승인 다중 워드 enum payload가 계속 `E4017`로 진단됨을 고정한다.

### 0.1.5-w6 — 대표 타입·연산 검증 행렬 및 혼합 실행 자동화 (S5-1)

- [x] **대표 타입 검증 행렬:** 모든 타입 조합을 수작업으로 나열하는 대신 저장 크기·정렬, SSA/메모리 표현, 소유권 분류, Optional 결과 표현 및 payload 구조를 기준으로 대표 타입을 선정한다.
  - [x] ZST 및 좁은 스칼라: `unit`, `bool`, `u8`, `i32`, `f32`.
  - [x] 한 워드 스칼라: `i64`, `f64`, `time.Duration`.
  - [x] 관리 값: `str`, 함수 값.
  - [x] Product: Record, Tuple, 제네릭 Record, 재귀 Record.
  - [x] Variant: Enum, Optional, Result, 중첩 Optional.
  - [x] 컨테이너: List, nested List, nested Map.
  - [x] 다중 워드 값: `Id<T>`, `Id<T>?` 및 승인된 중첩 Optional 결과.
  - [x] 큰 크기·정렬: 현재 소스 언어로 표현할 수 없는 Indirect 값은 Runtime 단위 테스트로 검증한다.
- [x] **연산 검증 행렬:** 대표 타입마다 다음 연산을 공통 fixture로 검증한다.
  - [x] 생성, 새 키 삽입, `len`.
  - [x] 인덱스 조회 적중 및 부재 트랩.
  - [x] `get` 적중·부재 및 저장된 `none`.
  - [x] `contains` 적중·부재.
  - [x] 중복 키 교체 및 인덱스 대입.
  - [x] `remove` 적중·부재.
  - [x] 복사, 스냅샷 및 COW 별칭 보존.
  - [x] 결과값의 독립 수명, 조기 반환 및 마지막 해제.
  - [x] HashMap 확장 및 슬롯 재배치.
- [x] 키 타입 `i64`, `bool`, `str`의 독립적인 경로를 검증하고 동일 내용을 갖는 서로 다른 문자열 객체의 키 동등성을 확인한다.
- [x] **실행 방식 검증:** 각 대표 타입과 연산을 JIT strict allocation audit, Debug/AOT, 실제 LLVM Release, Cranelift→LLVM 및 LLVM→Cranelift의 다섯 실행 방식에서 검증한다.
- [x] **혼합 모듈 경계:** 함수·모듈·패키지 단위 양방향 Map 생성·전달·반환·변경·해제를 검증한다.
- [x] **자동화된 fixture 생성:** 대표 타입 표와 공통 연산 템플릿을 사용해 검증 코드를 생성한다. 새 타입 지원 시 전체 연산 테스트를 개별적으로 다시 작성하지 않도록 한다.
- [x] `check`·`run`·`build`의 지원 판정 일치와 실제 LLVM 함수 선택 및 v1 ABI 호출을 자동 검증한다.
- [x] WASM Map 및 순회·enumerate의 미지원 범위는 WASM-1로 유지하고 정확한 source span의 `E4017`을 검증한다.
- [x] 전체 검증 행렬의 각 항목을 통과, 승인된 미지원, 실패 또는 미실행으로 구분한다. 미실행을 통과로 처리하지 않는다.

검증 근거: [`collections_map_matrix_e2e.rs`](../../crates/avocet-cli/tests/collections_map_matrix_e2e.rs)의 단일 대표 타입 표(`MATRIX_SPEC`, `T1`~`T22` 26개 구체 항목 `Pass` + `T23` 32B/16B-align Indirect `RuntimeOnly`)와 공통 템플릿 생성기(`render_type_functions`)로 `O1`~`O9` 및 양방향 혼합 함수를 자동 생성해 5개 실행 방식(`AVOCET_STRICT_ALLOC_AUDIT=1` JIT, Debug AOT, 실제 LLVM Release, Cranelift→LLVM, LLVM→Cranelift)을 검증했다(`AVOCET_TEST_REQUIRE_LLVM=1`, 8/8 통과). 생성된 모든 `llvm_*` 함수와 `run_batch`가 의도하지 않은 Cranelift fallback 없이 LLVM으로 컴파일되고 IR에 `@avocet_map_*_v1` 호출만 존재하며 레거시 심볼이 없음을 자동 검사한다. `o2_missing_map_key_traps_across_representative_categories_and_backends`는 8개 저장 범주의 부재 키 트랩을 JIT·Debug·LLVM Release에서, `key_kinds_matrix_covers_i64_bool_and_distinct_heap_str_keys`는 `i64`·`bool`·동일 내용의 별도 힙 `str` 키를 5개 실행 방식에서, `mixed_workspace_package_boundaries_cover_composite_optional_and_id_maps`는 4-패키지 워크스페이스(`types`·`clif_pkg`·`llvm_pkg`·`app`) 양방향 경계(`u8`, `Rec`, `Id<Item>?`, `(i64?)?`, `Result<i64, str>`)를 JIT·Debug·실제 LLVM Release(`llvm-modules >= 2`)에서, `check_run_build_parity_and_wasm_e4017_spans_match_matrix_contract`는 승인된 미지원 타입(`Wrap(Id<i64>)`, `[{i64: str}]`, `fn(u64) -> ()`)의 `check`/`run`/`build` `E4017` 일치 및 `wasm32-wasip2` Map 순회·enumerate의 정확한 줄 번호 `E4017`을 검증한다. 자동 행렬 검증 중 Cranelift에서 발견된 두 결함(`jit_ownership.rs`의 `specialize_cfg_records`가 `Ty::Map`/`Ty::Fn` 내부 제네릭 레코드를 누락하던 문제, `jit.rs`의 `index_list`가 필드 투영 `m["a"].x`의 문자열 상수 키를 거부하던 문제)을 함께 수정했다.

### 0.1.5-w7 — 소유권 계측, 속성·차등 테스트 및 실패 주입 (S5-2)

- [x] **소유권 계측:** 테스트 전용 카운터를 통해 clone, drop, RC, COW, allocation 및 raw move의 동작을 연산별 예상 횟수와 비교한다.
  - [x] 빌린 조회 및 `contains`에서 불필요한 값 복제·RC·COW가 없다.
  - [x] 소유 조회에서 필요한 소유권 하나만 생성한다.
  - [x] `remove`는 저장된 소유권을 이동하며 추가 clone을 수행하지 않는다.
  - [x] 중복 키 교체에서 이전 값은 정확히 한 번 해제된다.
  - [x] 독점 Map 변경에서 COW가 발생하지 않는다.
  - [x] 공유 Map 변경에서 필요한 엔트리 복제만 수행한다.
  - [x] 마지막 Map 해제에서 모든 소유 값이 정확히 한 번 정리된다.
- [x] **속성 기반 테스트:** 유효한 크기·정렬 조합, 복합 타입 구조 및 무작위 Map 연산열을 생성하고 참조 모델과 결과를 비교한다.
- [x] **차등 검증:** 동일 프로그램의 Cranelift 및 LLVM 실행 결과, 진단, 소유권 상태 및 실패 동작을 비교한다.
- [x] **실패 주입:** descriptor 검증 실패, 부분 clone 실패, 저장소 할당 실패 및 COW 실패에서 소비 입력과 초기화된 부분 상태가 정확히 정리되는지 확인한다.
- [x] 실패한 속성 테스트의 seed와 최소 재현 사례를 보존하고 회귀 테스트로 추가한다.

검증 근거: [`avocet-rt`](../../runtime/avocet-rt/Cargo.toml)와 [`avocet-cli`](../../crates/avocet-cli/Cargo.toml)에 기본 비활성화된 테스트 전용 `map-counters` cargo feature(릴리스 빌드 비용 0, `cargo check --locked --release -p avocet-rt` 확인)와 스레드 로컬 [`MapOwnershipStats`](../../runtime/avocet-rt/src/values.rs)를 추가하고, [`linker.rs`](../../crates/avocet-codegen-cranelift/src/linker.rs)가 feature 마커(`AVOCET_RT_FEAT_MAP_COUNTERS_V1`)로 계측/비계측 런타임 아티팩트를 결정적으로 일치시키도록 했다. [`values.rs`](../../runtime/avocet-rt/src/values.rs) 단위 테스트(19개)가 연산별 카운터(`map_ownership_counters_match_expected_per_operation_counts`), 전체 preflight/descriptor 거부(`v1_preflight_validation_rejects_all_invalid_inputs_without_touching_ownership`), `get` 복제 실패(`v1_get_clone_failure_preserves_map_and_leaves_output_uninitialized`), 문자열 키 Inline8/Indirect의 인덱스별 부분 `copy`·`cow` 복제 실패(`v1_string_key_copy_and_cow_partial_clone_failure_clean_every_failure_index`)를 검증한다. [`rt_map_storage_tests.rs`](../../runtime/avocet-rt/tests/rt_map_storage_tests.rs)는 스레드 로컬 OOM 카운트다운 기반 실제 `GlobalAlloc` 실패 주입(`allocation_failure_injection_cleans_owned_inputs_and_partial_state`, insert·copy·COW의 모든 할당 지점에서 소유 입력·부분 상태 누수 0 확인; 검증 중 `alloc_owned_bytes`의 2차 재할당 위험을 `try_reserve_exact`로 제거)과 33개 유효 `(size, align)` 조합 × 256케이스 `proptest`(매 단계 live 엔트리 수·참조 모델·카운터 불변식 검증)를 통과한다. [`map_value_plan_tests.rs`](../../crates/avocet-mir/tests/map_value_plan_tests.rs)는 깊이 3 합성 타입 256케이스 `proptest`로 레이아웃·해제 그래프·거부 사유 불변식을 확인한다. [`collections_map_ownership_e2e.rs`](../../crates/avocet-cli/tests/collections_map_ownership_e2e.rs)는 `--features map-counters` 및 `AVOCET_TEST_REQUIRE_LLVM=1`(6/6 통과)로 DESIGN-MEM-010의 7개 경계(`B1`~`B7`, `Rec`, `i64`)와 3-패키지 혼합 워크스페이스의 정확한 clone/drop/raw-move/COW/final-drop/alloc 횟수 및 Cranelift↔LLVM 차등 일치(JIT 엄격 감사, Debug AOT, 실제 LLVM Release, Cranelift→LLVM, LLVM→Cranelift), 32케이스 합성 타입 `check`↔실행 일치(`I15`) `proptest`, 32케이스 JIT 및 8케이스 Debug↔LLVM Release 무작위 연산열 차등 `proptest`(실패 seed는 `proptest-regressions/`에 자동 보존 설정), `E3099` 부재 키 트랩·`E4017` 진단 차등 일치를 검증했다.

### 0.1.5-w8 — PERF-5 성능 및 메모리 효율 검증 (S6-1)

- [x] **성능 기준 확정:** RFC-0008과 기존 성능 정책에 따라 Map 전용 성능·메모리 허용 기준(D3)을 승인받는다.
- [x] 다음 벤치마크를 동일 Release 환경에서 기준선 및 후보 구현과 비교한다.
  - [x] `map_scalar_insert`
  - [x] `map_scalar_lookup`
  - [x] `map_string_lookup`
  - [x] `map_record_insert`
  - [x] `map_optional_lookup`
  - [x] `map_cow_clone`
  - [x] `map_nested_drop`
  - [x] `map_memory_usage`
- [x] 동일한 해시 함수 및 용량 조건을 사용하는 Rust `HashMap` 대조군을 구성하고 실행 시간 및 메모리 사용량을 비교한다.
- [x] Map 준비 비용과 실제 연산 비용을 분리하고 중앙값, 측정 분포 및 실행 환경을 기록한다.
- [x] Avocet heap allocation과 Rust HashMap bucket allocation을 분리하여 측정한다.
- [x] 엔트리 크기, 테이블 용량, load factor, Inline/Indirect 저장 분포 및 원소당 live memory를 측정한다. 프로세스 RSS는 보조 지표로 기록한다.
- [x] descriptor/callback 중복 제거에 따른 생성 코드 크기와 컴파일 시간 변화를 측정한다.
- [x] 다음 성능·메모리 기준안을 검토하고 승인된 기준으로 최종 판정한다. 0.1.4의 알려진 Map 삽입·조회 성능 회귀 해소를 확인한다.
  - [x] 실행 시간 중앙값 회귀 5% 이내를 목표로 하며, 10% 초과는 실패로 처리한다. 5~10% 회귀는 원인 분석 및 별도 승인을 요구한다.
  - [x] 스칼라 및 16-byte 이하 trivial Id 값의 추가 값별 할당 0회.
  - [x] 문자열 키 `get`·`contains`·`remove`의 임시 키 할당 0회.
  - [x] 64-bit 환경에서 16-byte 이하 값의 Map 엔트리 크기 40-byte 이하.
  - [x] 100만 `i64` 엔트리의 원소당 메모리 사용량을 기존 구현의 50% 이하로 감소.
  - [x] PERF-5 대상 Map 읽기 벤치마크의 요구 함수가 모두 실제 LLVM으로 실행된다.

검증 근거: 승인된 D3 기준으로 Windows 11 x86-64 + Clang 23.1.7 LLVM Release 환경에서 [`measure_perf5.py`](../../tests/benchmarks/map_perf5/measure_perf5.py), 7개 시간 워크로드([`tests/benchmarks/map_perf5/`](../../tests/benchmarks/map_perf5/map_scalar_insert.avo)), 동일 해시·용량 Rust `HashMap` 대조군([`rust_control.rs`](../../tests/benchmarks/map_perf5/rust_control.rs)) 및 [`rt_map_storage_tests.rs`](../../runtime/avocet-rt/tests/rt_map_storage_tests.rs)의 `measure_perf5_memory_and_alloc_breakdown`으로 15회 교대 측정을 완료했다([Windows 측정 보고서](../reports/benchmarks/0.1.5-w8-map-perf5-windows.md), [원시 JSON](../reports/benchmarks/0.1.5-w8-map-perf5-windows.json)). 0.1.4 회귀는 `v0.1.3` 대비 `map_int_insert_lookup` 100k −17.39% / 1M −17.41%(peak RSS 107,476→58,260 KiB), `map_str_insert_lookup` 50k −5.04% / 500k −5.20%로 해소되었고 `1dee470` 대비 5개 지원 워크로드 모두 −23.76%~−76.86% 개선되었다. 64-bit 엔트리 크기 8~32B(≤40B), 1M `i64` 원소당 live memory 35.65 B/entry(기존 186.7 B/entry 대비 −80.9%, Rust `HashMap<u64, u64>`와 동일), 스칼라·`Id<T>` 값별 Avocet 힙 할당 0회, 문자열 키 `get`·`contains`·`remove` 임시 할당 0회, 전체 11개 벤치마크 Map 함수 100% 실제 LLVM 선택 및 `@avocet_map_*_v1` IR 호출을 확인했다. 4종 복합 타입 × 10리터럴 기준 Cranelift 오브젝트 크기는 −41.46%(63,349→37,082 B), 컴파일 시간은 −27.9%(36.11→26.05 ms) 단축되었고 LLVM descriptor/callback 수는 3/6으로 일정했다. Linux 교차 호스트 측정은 `0.1.5-w9`·`w10`으로 이관한다.

### 0.1.5-w9 — 메모리 안전성 검증 및 문서 동기화 (S6-2)

- [x] **메모리 안전성:** 전체 네이티브 Map 회귀를 `AVOCET_STRICT_ALLOC_AUDIT=1`로 실행하고 누수 및 소유권 불변식 위반이 없는지 검증한다.
- [x] Linux nightly ASAN 및 LSan 전체 검증을 실행한다. 기존 ptrace 제약으로 미실행된 LSan은 지원되는 CI 환경에서 재검증한다.
- [x] Rust Runtime의 ASAN 검증과 LLVM 생성 코드의 ASAN 검증을 구분한다. 생성 코드의 직접 load/store는 LLVM ASAN 계측, 슬롯 오염 테스트 및 필요한 canary 검증으로 보완한다.
- [x] Linux와 Windows에서 각각 정확성·성능·메모리 게이트를 검증한다. `w9`에서 확보하지 못한 플랫폼 검증은 미완료 상태로 `0.1.5-w10` 통합 게이트에 이관한다.
- [x] [RFC-0008 검증표](../rfcs/0008-generic-map-value-storage.md#verification), ADR-0018, Map 설계 문서, 영문·한국어 언어 명세, 타깃 지원표 및 기술 부채 문서를 실제 구현 결과와 동기화한다.
- [x] 공통 Map 구현 설계 승인 이후 기존 Map 값 저장 설계와 신규 설계의 중복 내용을 통합하고, Map 설계에 대한 단일 기준 문서를 유지한다.
- [x] 성능 측정 결과, 검증 행렬, 미지원 범위 및 남은 기술 부채를 보고서와 `0.1.5-w10` 통합 게이트에 반영한다.

검증 근거: [0.1.5-w9 메모리 안전성 감사 보고서](../reports/memory-audits/0.1.5-w9-map-memory-safety.md) 및 [0.1.5-w9 Linux PERF-5 보고서](../reports/benchmarks/0.1.5-w9-map-perf5-linux.md)([원시 JSON](../reports/benchmarks/0.1.5-w9-map-perf5-linux.json)).

- **엄격 할당 감사 (Linux):** `AVOCET_STRICT_ALLOC_AUDIT=1` + `AVOCET_TEST_REQUIRE_LLVM=1`에서 핵심 4개 크레이트(`avocet-rt`, `avocet-mir`, `avocet-codegen-cranelift`, `avocet-codegen-mlir`), Map CLI E2E 10개 스위트(`map_matrix_e2e` 10/10, `map_ownership_e2e --features map-counters` 6/6, `week97`, `week94`, `week85`, `std_json`, `lang6`, `optional_time_values`, `week88`, `remediation_r1`) 및 [`option_more_cases.avo`](../../tests/option_test/option_more_cases.avo)(`check`·`run`·Debug·LLVM Release `13/13` 모두 `3, 12, 2, 2, 2, 4`) 통과.
- **Nightly ASAN + LSan (`detect_leaks=1`, Linux):** `avocet-rt`(103), `avocet-mir`(67), `avocet-codegen-cranelift`(18) 총 188개 테스트 오류·누수 0건 통과.
- **생성 코드 3계층 ASAN + LSan 및 슬롯 canary (`tools/verify-map-asan.py`):** Rust 런타임 ASAN과 구분해 LLVM 생성 IR 모든 `define`에 `sanitize_address` 주입 + `clang -O1 -fsanitize=address` + `nm -u` `__asan_report_*`/`__asan_stack_malloc*` 검증으로 9/9 통과(대표 타입 `T1`~`T22` 통합 `map_all_types_llvm` 70 `define` 포함), Cranelift AOT 테스트 전용 `AVOCET_MAP_SLOT_CANARY=1`(앞뒤 8B canary + `0xA5` 오염, 기본 비용 0, 캐시 키 분리) + ASAN 런타임 12/12 통과, 혼합 Cranelift(canary) + LLVM(`sanitize_address`) + ASAN 런타임 단일·워크스페이스(`map_mixed` 11/13 LLVM, `map_narrow_mixed` 5/9 LLVM 등) 5/5 통과. `avocet-rt`에 0B~32B/16B 정렬 7개 레이아웃 슬롯 오염·canary 단위 테스트 추가.
- **감사 중 발견·수정한 결함 2건:** (1) Linux glibc `atexit` 종료 덤프가 `__cxa_thread_atexit` 이후 `DEFERRED_FREE_LIST` TLS에 접근해 abort하던 문제([`deferred.rs`](../../runtime/avocet-rt/src/deferred.rs)·[`values.rs`](../../runtime/avocet-rt/src/values.rs) `try_with` 수정), (2) [`option_more_cases.avo`](../../tests/option_test/option_more_cases.avo) 중첩 패턴 매칭 `(Some(Some(before)), Some(Some(after)))`에서 [`fbip.rs`](../../crates/avocet-mir/src/fbip.rs) `find_elidable_rc_pair`가 borrow 출처를 1단계만 추적해 바깥 튜플 해제 전에 `before`의 RC 쌍을 잘못 제거하던 UAF 결함(전이적 출처 추적 `collect_borrow_sources` / `inst_invalidates_borrow_source` 수정 및 [`mvs_copy_on_write_tests.rs`](../../crates/avocet-mir/tests/mvs_copy_on_write_tests.rs)·[`collections_map_matrix_e2e.rs`](../../crates/avocet-cli/tests/collections_map_matrix_e2e.rs) 회귀 고정).
- **Linux PERF-5 교차 검증:** 15회 교대 측정으로 `v0.1.3` 대비 `map_int` −11.86%/−19.33%, `map_str` −6.43%/−7.29%, `1dee470` 대비 5개 워크로드 −29.7%~−62.3%, 1M `i64` 35.65 B/entry(Rust 대조군 동일), 스칼라/`Id`/문자열 조회 할당 0회, 11/11 벤치마크 Map 함수 실제 LLVM 실행으로 D3 전 항목 통과(Windows는 `w8`에서 통과).
- **문서 단일화 및 동기화:** [`generic-map-value-storage.md`](../design/memory/generic-map-value-storage.md)(`DESIGN-MEM-009`)를 Map 단일 기준 설계 문서로 통합하고 [`common-map-implementation.md`](../design/memory/common-map-implementation.md)(`DESIGN-MEM-010`)를 `superseded`로 전환했다. [RFC-0008 검증표](../rfcs/0008-generic-map-value-storage.md#verification), [ADR-0018](../adr/0018-generic-map-value-storage.md), 영문·한국어 명세, [타깃 지원표](../reference/target-support.md), [기술 부채](../roadmap/technical-debt.md), [백로그](../roadmap/backlog.md)를 동기화했다.
- **`0.1.5-w10` 이관 항목:** `w9` 수정분(`fbip.rs`, `deferred.rs`, `AVOCET_MAP_SLOT_CANARY=1`, `option_more_cases`)을 포함한 Windows 최종 통합 재검증 및 `0.1.5` 릴리스 게이트 마감.

### 0.1.5-w10 — LANG-7 통합 검증 및 릴리스 게이트

- [x] RFC-0008 검증 행렬을 Windows·Linux 네이티브에서 실행하고 `AVOCET_STRICT_ALLOC_AUDIT=1`, ASAN, LSan, 기존 CLI 회귀, JSON과 성능 기준선 결과를 기록한다. LLVM 실행을 검증하지 못하면 완료로 판정하지 않는다. (`w9` Linux 전체 + `w10` Windows 최종 재검증 및 [v0.1.5 릴리스 게이트](../reports/release-validation/v0.1.5-release-gate.md) 기록 완료)
- [x] LANG-7의 다중 워드·중첩 값·혼합 실행을 통합 검증한다. 영문·한국어 명세(`v0.4.19`), 설계와 지원표를 결과에 맞추고 공통 릴리스 게이트에 근거를 연결한다.
- [ ] 태그 커밋의 원격 CI, 비Windows 배포 아카이브 스모크, `v0.1.5` 태그 발행(수행하지 않았다. 변경은 0.1.6에 포함해 배포했다. [0.1.5 릴리스](releases/v0.1.5.md)).

검증 근거: [v0.1.5 릴리스 게이트 보고서](../reports/release-validation/v0.1.5-release-gate.md) 및 [v0.1.5 릴리스 문서](releases/v0.1.5.md).

- **Windows 엄격 할당 감사 및 LLVM Release 최종 재검증 (`w9` 수정분 포함):** `AVOCET_STRICT_ALLOC_AUDIT=1` + `AVOCET_TEST_REQUIRE_LLVM=1`에서 핵심 4개 크레이트(`avocet-rt`, `avocet-mir`, `avocet-codegen-cranelift`, `avocet-codegen-mlir`), Map CLI E2E 9개 스위트(104/104: `map_matrix_e2e` 10/10, `week97` 46/46, `week94` 7/7, `week85` 9/9, `week88` 8/8, `std_json` 3/3, `lang6` 4/4, `optional_time_values` 3/3, `remediation_r1` 14/14), `map_ownership_e2e --features map-counters`(6/6) 및 [`option_more_cases.avo`](../../tests/option_test/option_more_cases.avo) 4경로(`check`·`run` strict+canary·Debug canary·LLVM Release `13/13` 모두 `3, 12, 2, 2, 2, 4`) 통과.
- **Windows 전체 워크스페이스 & CI 동등 검사:** `AVOCET_TEST_REQUIRE_LLVM=1 AVOCET_TEST_REQUIRE_NATIVE=1 cargo test --locked --workspace --no-fail-fast` 911 통과·0 실패·2 ignored(`rt_map_storage_tests` 릴리스 벤치마크 2건), `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets --all-features -- -D warnings`, `fmt_tests` 12/12, `fuzz_proptest --release` 4/4, `tools/proto-py` 12/12, `mcp-config.test.js` 3/3 통과.
- **`v0.1.3` 대비 Windows 언어 기능 15회 교대 비교 및 배포 스모크:** [비교 JSON](../reports/benchmarks/0.1.5-w10-language-feature-comparison-windows.json) 18/18 출력 일치, 전체 함수 100% LLVM, `map_int` **−29.0%/−28.0%**, `map_str` **−17.6%/−14.7%**로 0.1.4 Map 회귀 완전 해소 확인. `tools/package-release.py x86_64-pc-windows-msvc --smoke --offline` 통과(`SHA-256: 2df55ed0309d3de1a2426e88a2398f3128ba50374d472eca5d885e5cb0f998b0`), 버전 `0.1.5`·압축 명세 `v0.4.19`·`CHANGELOG.md`·`version_handshakes_and_release_artifacts_are_synced`·`tools/check-docs.py` 통과.
- **w10에서 발견·수정한 결함 2건:** (1) Windows `.rlib`의 `lib.rmeta/` 메타데이터에 포함된 `#[cfg]` 항목 이름 때문에 `linker.rs`의 `artifact_matches_map_counters`가 비계측 Windows `libavocet_rt.rlib`를 거부하던 문제(`ar` 심볼 테이블·오브젝트 멤버만 검사하도록 수정 및 단위 회귀 추가), (2) `tools/package-release.py`가 Windows `rustc 1.100.1`에서 호스트 타깃에 `--target`을 명시해 `avocet.exe`가 누락되고 Cargo 1.100 `build/*/out` 레이아웃을 못 찾던 문제 수정.

#### 0.1.5 공통 Map 구현 완료 조건

- [x] 공통 Map 구현 설계가 승인되었으며 미해결 설계 결정(`D0`~`D5`)과 RFC-0025 의존성이 정리되고 [`generic-map-value-storage.md`](../design/memory/generic-map-value-storage.md)로 단일화되었다(`w1`~`w9`).
- [x] P1~P4의 정확성 및 지원 판정 결함이 수정되었다(`w1`·`w2`).
- [x] Map 값의 저장 크기·정렬·소유권·지원 여부를 공통 `MapValuePlan`에서 결정한다(`w2`).
- [x] Cranelift와 LLVM의 Map 전용 타입별 저장 분기 및 중복 소유권 분류가 제거되었다(`w2`·`w3`).
- [x] Map 생성·조회·변경·복사·해제가 공통 v1 ABI를 사용한다(`w3`).
- [x] Map 객체당 하나의 descriptor를 보유하며 승인된 메모리 효율 기준을 충족한다(`w4`·`w8`·`w9`).
- [x] 승인된 대표 타입·연산·실행 방식의 전체 검증 행렬을 통과했다(`w6`·`w9`·`w10`).
- [x] 함수·모듈·패키지 혼합 실행에서 결과와 소유권 처리 횟수가 일치한다(`w6`·`w7`·`w9`·`w10`).
- [x] 실제 LLVM Release 실행을 확인했으며 fallback을 LLVM 완료로 계산하지 않았다(`w3`·`w6`·`w8`·`w9` Linux + `w10` Windows 최종 재검증 완료).
- [x] strict allocation audit, ASAN 및 LSan 검증을 완료했다(`w9` Linux ASAN+LSan·LLVM `sanitize_address`·canary + `w10` Windows 엄격 할당 감사·canary 최종 재검증 완료).
- [x] 승인된 PERF-5 및 메모리 게이트를 Windows(`w8`·`w10`)와 Linux(`w9`) 모두 통과했다(`w8`·`w9`·`w10`).
- [x] 설계, 언어 명세(`v0.4.19`), 지원표, RFC 검증표 및 구현 상태가 일치한다(`w9`·`w10`).
- [x] 미지원·실패·미실행 항목의 처리 범위가 명확하며 필수 검증이 미완료된 상태에서 0.1.5를 완료 처리하지 않는다([v0.1.5 릴리스 게이트](../reports/release-validation/v0.1.5-release-gate.md)에 로컬 통과 항목과 원격 CI·비Windows 아카이브 미확인 항목 분리 기록).

## 0.1.5 이후로 분리하는 작업

- RFC-0018 기반 Map borrowed iteration의 추가 최적화.
- `map[key].field`의 borrowed projection 및 불필요한 owned lookup 제거.
- `get` 결과의 Optional box allocation 제거 최적화.
- RFC-0025 기반 List·Pool·Closure의 공통 값 저장 및 해제 구조 확장.
- PERF-2의 상자 없는 Optional 구현.
- WASM-1의 WASM Map 지원 확대.
- 승인 범위를 넘어서는 다중 워드 Tuple·Enum·Closure payload 지원.
- Map 저장 및 소유권 불변식의 정형 검증.

## Acceptance Criteria

- [RFC-0008의 Verification](../rfcs/0008-generic-map-value-storage.md#verification) 중 LANG-7 범위의 필수 검증에 재현 명령과 통과 근거가 있다. 특정 Optional 타입 예외, 트리 방출기 우회, 묵시적 LLVM fallback은 완료 근거로 인정하지 않는다.
- WASM-1과 PERF-2 범위는 별도로 표시한다. `python tools/check-docs.py`와 [공통 릴리스 기준](../quality/release-criteria.md)을 통과한다.
- 미완료 조건은 이유와 후속 작업을 명시하고 완료로 표시하지 않는다.

## Status

`0.1.5-w1`~`w10`(설계 단계 `S0`~`S6` 및 통합 릴리스 게이트)의 구현과 Windows·Linux 로컬 검증을 모두 완료했다. [v0.1.5 릴리스 게이트](../reports/release-validation/v0.1.5-release-gate.md) 및 [v0.1.5 릴리스 문서](releases/v0.1.5.md)에 근거를 연결했다. `v0.1.5` 태그는 만들지 않았고 변경을 0.1.6에 포함해 배포했다.
