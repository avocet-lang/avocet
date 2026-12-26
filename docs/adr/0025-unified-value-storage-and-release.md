---
title: 네이티브 값의 저장과 해제 분류를 공통 ReleasePlan으로 단일화한다
id: ADR-0025
type: adr
status: active
implementation: complete
since: v0.1.6
last-reviewed: 2026-12-25
related: [RFC-0008, RFC-0025, ADR-0006, ADR-0008, ADR-0018, ARCH-TYPE-002, ARCH-MEM-002, ARCH-MEM-003, ARCH-COMP-002, DESIGN-MEM-006, DESIGN-MEM-009, DESIGN-MEM-011]
---

# ADR-0025: 네이티브 값의 저장과 해제 분류를 공통 ReleasePlan으로 단일화한다

## Context

`v0.1.4`에서 바이트 배치 계산은 `ValueLayouts`(`DESIGN-MEM-006`)로, `v0.1.5`에서 Map 값 저장·해제는 `MapValuePlan`(`DESIGN-MEM-009`)과 `ValueDescriptorV1`로 단일화되었다. 그러나 Map 이외의 네이티브 위치(옵션·`Result`·enum payload, 튜플, 레코드 필드, 리스트, 풀, 클로저 캡처, 태스크 캡처 승격)에는 여전히 위치별 분산 분류 함수(`payload_kind`, `leaf_payload`, `native_tuple`, `list_field`, `value_kind`, `drop_symbol`, `pool_layouts`, LLVM `release_kind`)가 남아 있어 위치별 `E4017` 불일치, 제네릭 레코드 옵션 누락, `[[(i64, str)]]` 해제 불가, 조용한 누수 위험이 반복되었다.

또한 기존 4축 계층(`ValueLayouts` → `MapValuePlan` / `ReleasePlan`, 직교 `ValueEqPlan`)과의 책임 충돌 없이 `v0.1.5`의 구현 자산을 재사용하고, [RFC-0025](../rfcs/0025-unified-value-storage-and-release.md)의 미해결 질문 4건을 확정할 필요가 있었다.

## Decision

1. **공통 `ReleasePlan` 승격:** 별도의 병렬 그래프를 신설하지 않고, `avocet-mir/src/map_value.rs`의 유한 해제 그래프(`ReleaseId`, `ReleaseNode`, `ReleaseClass`, `RuntimeRelease`)를 위치 중립 `ReleasePlan`·`ReleasePlanner`(모듈 단위 `Ty` 캐시)로 승격한다. `MapValuePlan`은 그 위의 Map 전용 뷰/별칭으로 유지하고 `ValueLayouts`·`ValueEqPlan`과의 직교 경계를 보존한다.
2. **비정형·중첩 리스트 해제(Q1):** 기존 고속 리스트 해제 경로(`avocet_list_drop`, `avocet_list_drop_str`, `avocet_list_drop_boxed`, `avocet_list_drop_sized`, `avocet_list_drop_closures`, `avocet_list_drop_lists`)를 유지하고, 그 외 원소(`[[(i64, str)]]`, `[[i64?]]`, `[[[T]]]`, `[Map]`, `[Pool]` 등)를 위해 `ValueDescriptorV1::drop_at` 시그니처를 재사용하는 범용 런타임 함수 `avocet_list_drop_with_drop_at` 1개를 추가한다.
3. **스코프 한정 타입 저장 금지(Q2):** `ffi.View<T>`·`ffi.PinGuard<T>`와 동일하게 `TaskHandle<T>`·`TaskScope`의 `Optional`·`Result`·`Tuple`·레코드·컬렉션 저장을 일괄 금지하며 프런트엔드 진단(`E6010`/`E2044`)과 `ReleasePlan`에서 이중 차단한다.
4. **태스크 캡처 승격의 동시성 정책 분리(Q3):** `jit_task::promotable`과 `promote_capture`는 공통 `ReleasePlan`의 구조적 소유권 그래프를 재사용해 중복 타입 분류를 제거하되, 해제 가능성과 태스크 캡처 가능성을 동일시하지 않고 스코프 제약·스레드 간 전달 가능성·런타임 스레드 안전성·원자적 RC 지원 여부를 별도의 동시성 정책으로 검사한다. 기존 보수적 허용 범위는 안전성이 검증된 타입부터 단계적으로 확장한다.
5. **Pool 1-word 빠른 경로 실측 결정(Q4):** `0.1.6-w4`에서 `Pool<T>`를 `ValueDescriptorV1` 통합 경로로 먼저 이관하고, 15회 교대 벤치마크에서 1-word 풀 조회·삽입에 `> 3%` 회귀가 확인될 때만 1-word 전용 빠른 경로(`stride <= 8`)를 추가한다.

## Alternatives

- **위치별 누락 타입만 개별 추가:** 변경은 작지만 새 타입마다 위치별 불일치와 조용한 누수 위험이 재발한다.
- **`MapValuePlan`과 별개로 `ReleasePlan`을 이중 구현:** `v0.1.5`에 검증된 유한 그래프·재귀 참조·`ValueLayouts` 연결이 중복되어 단일 진실 공급원(SSOT)을 훼손한다.
- **모든 리스트 해제를 `drop_at`으로 일원화:** 스칼라·문자열 리스트의 핫 경로에 원소당 간접 호출 비용이 추가된다.
- **`ReleasePlan` 성공을 곧 태스크 캡처 가능으로 취급:** 스레드 비안전 런타임 핸들이나 스코프 한정 핸들이 워커 스레드로 전달되는 동시성 결함을 초래할 수 있다.

## Consequences

- **얻는 것:** Cranelift·LLVM·`check`가 단일 `ReleasePlan`과 구조적 `E4017` 사유를 공유하고, 분류 누락에 의한 조용한 누수가 구조적으로 차단된다. 중첩 상자 리스트(`[[(i64, str)]]`, `[[i64?]]`)와 비-Map 위치의 `Duration`/`Instant`·좁은 정수 옵션·제네릭 레코드 옵션이 일괄 해소된다.
- **치르는 비용:** `0.1.6-w3`~`w6`에 걸쳐 백엔드 분류기 교체, `Pool`/`Closure` descriptor ABI 이관(`w4`~`w5`), 프런트엔드 스코프 진단 승격(`w6`)과 영구 오브젝트 캐시 무효화가 필요하다.
- **Q4 결과 (2026-12-25):** 15회 교대 측정에서 Cranelift `Pool.set`이 `0.1.5`보다 `> 3%` 느렸다(`93b15f5` 한 커밋에서 `pool_get_set` +32.3%). 기존 ABI 안의 호출 지점 최적화만으로는 기준 안으로 돌아오지 않아, trivial 1-word 값의 `set`에 한해 레지스터 진입점 `avocet_arena_set_word_v1`을 추가했다. 같은 `ValueDescriptorV1` 풀과 상태 기계를 쓰며 호출 규약만 다르다. 조회·삽입·제거와 LLVM·WASM은 descriptor 진입점을 유지한다. [풀 설계](../design/memory/pool-and-handle.md#performance-considerations) · [hotfix](../hotfix/completed/2026-12-25-value-storage-performance-regressions.md)
- **재검토 조건:** 상자 없는 `Optional`(PERF-2) 도입 시 `ReleaseClass`에 인라인 태그 표현을 확장하고, WASM-1이 네이티브 콜백 없는 정적 해제 코드를 생성할 때 `ReleasePlan` 소비 규약을 확장한다.

## Related Documents

- [RFC-0025](../rfcs/0025-unified-value-storage-and-release.md)
- [ReleasePlan 설계](../design/memory/release-plan.md) · [ReleasePlan 아키텍처](../architecture/release-plan.md)
- [범용 Map 값 저장](../design/memory/generic-map-value-storage.md) · [공통 Value Layout](../design/memory/value-layout.md)
- [ADR-0018](0018-generic-map-value-storage.md) · [ADR-0006](0006-common-value-layout.md) · [ADR-0008](0008-native-check-rejected-bodies.md)
