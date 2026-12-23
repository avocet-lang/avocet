---
title: 공통 Map 구현
id: DESIGN-MEM-010
type: design
status: review
implementation: partial
since: pending
last-reviewed: 2026-12-24
related: [RFC-0001, RFC-0008, RFC-0018, RFC-0019, RFC-0023, RFC-0025, ADR-0006, ADR-0018, DESIGN-MEM-002, DESIGN-MEM-006, DESIGN-MEM-009, DESIGN-CG-001, DESIGN-CG-002]
---

# 공통 Map 구현

> 검토 중인 설계다. S0~S6-1(`0.1.5-w1`~`w8`, Windows PERF-5)이 구현·검증되어 있으며 S6-2(`w9`~`w10`, Linux 교차 검증·ASAN/LSan·명세 동기화)가 남아 있다. 측정값은 "실측", 설계에서 계산한 값은 "설계 예상"으로 표시한다.

## 목적과 범위

Map 값 타입이 늘 때마다 컴파일러, 두 백엔드, 런타임, 테스트를 따로 고치는 구조를 없앤다. 값의 크기와 정렬, 소유권 분류를 한 곳에서 정하고 나머지 계층은 그 결과를 읽게 한다.

이 문서가 정하는 것은 계층 사이의 구현 구조, 검증 방법, 이관 순서다. 저장 계약과 런타임 ABI는 다시 정의하지 않는다.

| 질문 | 문서 |
| --- | --- |
| descriptor와 슬롯의 저장·소유권 계약은 무엇인가 | [범용 Map 값 저장](generic-map-value-storage.md) |
| C 서명과 승인된 의미론은 무엇인가 | [RFC-0008](../../rfcs/0008-generic-map-value-storage.md) |
| 누가 무엇을 만들고, 어떻게 검증하고, 어떤 순서로 옮기나 | 이 문서 |

## 관련 RFC·ADR·설계

| 문서 | 상태 | 이 설계에서 지키는 것 |
| --- | --- | --- |
| [RFC-0001](../../rfcs/0001-memory-mvs-perceus.md) | 기존 계약 | 값 의미론, 참조 카운트, COW |
| [RFC-0008](../../rfcs/0008-generic-map-value-storage.md) | 승인 | `ValueDescriptorV1` 40바이트 ABI, `_v1` 함수, 실패 시 소유권 |
| [RFC-0018](../../rfcs/0018-common-iteration-design.md) | 승인 | 순회 계약. 이 설계에서 다시 구현하지 않는다 |
| [RFC-0019](../../rfcs/0019-structural-value-comparison.md) | 승인 | Map 동등 비교와 빌린 조회. 다시 구현하지 않는다 |
| [RFC-0023](../../rfcs/0023-pool-id-identity-stability-and-generation-exhaustion.md) | 기존 계약 | `Id<T>`는 16바이트이고 RC가 없다 |
| [RFC-0025](../../rfcs/0025-unified-value-storage-and-release.md) | **제안, 미승인** | 해제 계획과 두 워드 payload. 겹치는 부분은 [위험과 미해결 질문](#위험과-미해결-질문)에서 결정을 요청한다 |
| [ADR-0006](../../adr/0006-common-value-layout.md), [Value Layout](value-layout.md) | 기존 계약 | 크기와 정렬의 단일 출처는 `ValueLayouts` |
| [ADR-0018](../../adr/0018-generic-map-value-storage.md) | 기존 결정 | 공통 descriptor와 typed callback |

## 현행 구현 분석

### 기준 커밋

기준은 `develop`(`b2ca7a5`)이다. 복합 값의 LLVM descriptor는 아직 `develop`에 없고 `llvm`(`9b47ed8`)에만 있다. `llvm`은 `develop`을 모두 포함하고 38커밋 앞선다. 이미 끝난 일을 남은 일로 적지 않도록 둘을 구분한다. 아래 분석에서 별도 표시가 없으면 `llvm` 기준이다.

| 항목 | `develop` | `llvm` |
| --- | --- | --- |
| 런타임 `_v1` ABI, Cranelift 복합 값 | 있음 | 있음 |
| LLVM 값 descriptor | 런타임 factory(스칼라 8/8, `str?`, `Id`) | `map_value_descriptor`가 `ValueLayouts`로 생성 |
| `needs_rc`, `is_niche_optional`의 공통 위치 | 없음 | [`value_layout.rs`](../../../crates/avocet-hir/src/value_layout.rs) |
| 혼합 workspace의 중첩 값 | 없음 | `map_mixed`에 `(i64, str)`, `{i64: str}` |
| 스칼라 descriptor 크기의 백엔드 차이 | 확인하지 않음 | 있음([P1](#확인된-결함)) |

### 이미 공통이며 재사용할 구조

| 구조 | 위치 | 재사용 방식 |
| --- | --- | --- |
| `ValueLayouts::{memory_layout, value_representation, abi_lowering, field_offset}` | [`value_layout.rs`](../../../crates/avocet-hir/src/value_layout.rs) | 크기·정렬의 유일한 입력 |
| `ValueDescriptorV1`, `StoredValue`, `SlotStorage` | [`values.rs`](../../../runtime/avocet-rt/src/values.rs) | ABI 유지, 내부 저장만 바꾼다 |
| `avocet_map_*_v1` 함수군, `CORE_FNS` 서명 고정 | [`values.rs`](../../../runtime/avocet-rt/src/values.rs), [`core.rs`](../../../runtime/avocet-rt/src/core.rs) | 두 백엔드의 공통 ABI |
| `avocet_map_lookup_borrowed_v1`, `avocet_map_iter_*_v1` | [`values.rs`](../../../runtime/avocet-rt/src/values.rs) | 복제 없는 조회와 순회 |
| `MapKeyKind` | [`values.rs`](../../../runtime/avocet-rt/src/values.rs) | 키 분류. 값 분류와 독립 |
| `load_layout_value`, `store_layout_value` | [`jit.rs`](../../../crates/avocet-codegen-cranelift/src/jit.rs) | SSA 값과 메모리 표현의 변환 |
| `map_value_descriptor`(모듈 상수, 중복 제거) | [`llvm_lower.rs`](../../../crates/avocet-codegen-mlir/src/llvm_lower.rs) | LLVM descriptor 생성기 |
| 지연 해제, 할당 감사, `AllocStats` | [`alloc.rs`](../../../runtime/avocet-rt/src/alloc.rs) | 검증 계측 |

### 백엔드별로 중복된 구현

| 같은 판단 | Cranelift | LLVM | 런타임·기타 |
| --- | --- | --- | --- |
| 저장할 수 있는 값인가 | `map_value_supported`, `map_optional_described` | `map_value_layout`, `release_layout` | JSON의 `native_map_value`, `map_kind` |
| 슬롯 크기와 정렬 | `map_inline_layout`, 상수 `8, 8` | `ValueLayouts`, `value_llvm_ty` 문자열 표 | `legacy_descriptor`의 8/8 |
| 복제·해제 방법 | `value_kind`, `payload_kind`, `leaf_payload`, `drop_symbol`, `compile_map_value_callbacks` | `release_layout` 문자열, `emit_drop_value` | `legacy_descriptor` 함수와 정적 표(같은 내용 두 벌) |
| 상자 크기 | `emit_tagged_size` 등의 상수 16 | `fixed_box_size` | `avocet_tagged_new1` |
| `get`·`remove`의 `Some` 만들기 | [`jit.rs`](../../../crates/avocet-codegen-cranelift/src/jit.rs) 한 벌 | `avocet.map_try_get`, `avocet.map_remove` 두 벌 | — |

Cranelift 분류 코드는 [`jit_values.rs`](../../../crates/avocet-codegen-cranelift/src/jit_values.rs)와 [`jit_ownership.rs`](../../../crates/avocet-codegen-cranelift/src/jit_ownership.rs), LLVM 분류 코드는 [`lower.rs`](../../../crates/avocet-codegen-mlir/src/lower.rs)에 있다.

### 남은 타입별 분기

- Cranelift의 Map 생성과 인덱스 대입은 각각 세 갈래다. legacy kind, `Id`용 스택 descriptor, 생성된 callback으로 나뉜다. 대입의 첫 갈래는 상태를 반환하지 않는 `avocet_map_insert`를 부른다.
- `map_inline_layout`은 `Id`를 이름으로 찾아 16바이트로 정한다.
- LLVM은 `value_llvm_ty` 문자열(`i1`, `i64`, `i128`, `float`, `double`)로 슬롯 타입과 정렬을 다시 정한다.
- 런타임에는 `avocet_value_descriptor_v1_for_optional_str`, `_for_id`, `_for_legacy_kind`가 남아 있다.

### 고정 크기에 의존하는 코드

- `Option`과 `Result`의 상자를 16바이트로 가정한다. Cranelift는 `jit_ownership.rs`의 여섯 곳, LLVM은 `fixed_box_size`다.
- `avocet_tagged_new1(tag, word)`은 payload를 한 워드만 받는다. 호출하거나 가져오는 줄은 Cranelift 14곳, LLVM 9곳이다.
- Cranelift의 생성된 callback descriptor는 크기와 정렬을 `8, 8`로 고정한다.
- LLVM `avocet.map_remove`는 슬롯 정렬을 8로 고정한다.
- 런타임 `read_word`(JSON)와 `avocet_map_keys_v1`(간격 1 또는 8)은 한 워드를 전제로 한다. 키는 계약상 한 워드이므로 뒤의 제한은 유지한다.

## 문제점과 근본 원인

### 확인된 결함

아래 증상은 기준 커밋의 debug 빌드와 Clang 18에서 재현한 것이다. P1·P2는 0.1.5-w1에서 저장 폭과 읽기·쓰기 변환을 수정했다. P3·P4는 0.1.5-w2에서 수정했다. P3는 지원 판정과 callback 생성이 같은 `MapValuePlan`을 쓰게 해서, P4는 Map 키를 일반 피연산자 읽기 규칙으로 판정해서 고쳤다.

| ID | 증상 | 원인 |
| --- | --- | --- |
| **P1** | LLVM 함수가 만든 `{i64: bool}`의 `false`를 Cranelift 함수가 읽으면 진단 없이 **`true`**가 나온다. 반대로 Cranelift가 만든 `bool`·`f32` Map을 LLVM이 읽으면 `E3014`로 중단한다. | LLVM은 `ValueLayouts`에 따라 bool 1/1, f32 4/4를 쓰고 Cranelift와 런타임은 8/8을 쓴다. Cranelift는 1바이트만 쓰인 슬롯에서 8바이트를 읽는다. |
| **P2** | `json.decode<{str: bool}>`로 만든 Map을 LLVM Release에서 읽으면 `E3014`로 중단한다. JIT는 정상이다. | [`json.rs`](../../../runtime/avocet-rt/src/json.rs)가 8/8 legacy descriptor로 Map을 만든다. |
| **P3** | `{i64: time.Duration}`, `{i64: Gen<i64>?}`, Cranelift의 `{i64: [[str]]}`가 `check`를 통과한 뒤 `unsupported captured value`로 실패한다. | 지원 판정과 callback 생성이 서로 다른 분류를 쓴다. |
| **P4** | `map[lines.len] = v`처럼 키가 필드 표현식이면 Cranelift가 `E4017`을 낸다. | 인덱스 대입의 키 하강이 장소 표현을 일부만 처리한다. |

P1은 잘못된 결과를 조용히 내므로 가장 심각하다. 검사 순서도 P1을 막지 못한다. `out` 정렬 검사는 큰 슬롯을 작은 슬롯에 쓰는 방향만 우연히 잡는다. 정렬이 맞았다면 스택을 넘겨 썼을 것이다. `i64`, `f64`, `str`, `unit`과 한 워드 복합 값은 네 방향에서 조회·삭제·COW가 모두 맞았다. 수정 후 함수·모듈 경계의 양방향 `bool`·`f32` 회귀와 JSON Map 회귀는 [`week97_llvm_pools_maps_e2e.rs`](../../../crates/avocet-cli/tests/week97_llvm_pools_maps_e2e.rs), [`week94_llvm_workspace_e2e.rs`](../../../crates/avocet-cli/tests/week94_llvm_workspace_e2e.rs)에서 확인한다.

### 근본 원인

| ID | 원인 | 결과 |
| --- | --- | --- |
| **R1** | 값의 크기, 소유권, 지원 여부를 계층마다 따로 정한다. | P1, P2, P3. 새 타입마다 여러 곳을 고친다 |
| **R2** | 태그 상자가 한 워드 payload만 담는다. | `Id<T>??`, `(Id<T>, i64)`, `Result<Id<T>, str>` 미지원 |
| **R3** | 슬롯마다 descriptor를 저장한다. | 엔트리 88바이트 |
| **R4** | 이전 ABI 어댑터가 새 경로와 함께 남아 있다. | 상태 무시, 타입별 분기 유지 |
| **R5** | 테스트가 픽스처 이름 단위로 늘었다. | 레이아웃이 다른 값의 조합 누락을 알 수 없다 |

**`Id<T>??`는 Map의 문제가 아니다.** Map 없이 `let a: Option<Id<i64>?> = Some(Some(id))`만 써도 `E4017`이다. Map에서는 `Id<T>?`의 저장과 `[]` 조회가 되고, 결과를 한 번 더 감싸는 `get`과 `remove`만 막힌다.

### 정확성·안전성·성능 부채

모두 실측이다. 할당은 현재 소스로 만든 release 런타임에서 `malloc` 호출을 셌다.

| 항목 | 값 |
| --- | --- |
| 엔트리 크기 | 88바이트 = 키 16 + 저장 값 72(슬롯 24, descriptor 40, 초기화 표시와 padding 8) |
| `i64` 100만 개의 메모리 | 엔트리당 186.7바이트, 용량 1,835,008. 키와 `u64`만 담은 Rust 복제 모델은 52.4바이트 |
| 문자열 키의 `get`, `contains`, `remove` | 호출마다 임시 키 할당 1회. `lookup_borrowed_v1`은 0회 |
| 문자열 키 조회 시간(20바이트 키, 1개 Map) | `get` 약 31.6ns, 빌린 조회 19.2ns |
| 스칼라 키의 `get`, `contains`, `remove` | 추가 할당 0회 |
| Cranelift callback | Map 리터럴 1개에 함수 7개·523바이트, 3개에 17개·1,489바이트. LLVM은 descriptor 1개, callback 2개 |
| LLVM Map 순회 | `keys` 목록을 만들고 항목마다 값을 복제하며 튜플을 할당한다. [RFC-0018](../../rfcs/0018-common-iteration-design.md)의 계약과 다르고 0.1.5 범위 밖이다 |

LLVM의 COW는 이전 함수 `avocet_cow_map`을 부른다. 이 함수는 복사 실패를 debug 빌드에서만 검사한다.

### 문서와 구현의 불일치

| 문서의 설명 | 실제 | 처리 |
| --- | --- | --- |
| [범용 Map 값 저장](generic-map-value-storage.md): Map마다 descriptor 하나, 슬롯에는 중복하지 않음 | 엔트리마다 복사 | 구현을 고친다(S3) |
| 같은 문서: 생성·삽입·COW가 모두 v1 | Cranelift 대입과 LLVM COW는 이전 함수 | 구현을 고친다(S2) |
| 같은 문서: Inline8 정책 | 1..=16바이트는 모두 16바이트 슬롯 | 문서를 고친다. Inline8의 필요성은 S3 측정으로 판단한다 |
| 같은 문서: `(타입, ABI 버전)` 캐시 | LLVM만 모듈 안에서 중복 제거 | 구현을 고친다(S2) |
| 같은 문서: 영구 캐시가 없음, 같은 영문 문단이 두 번 | [ADR-0023](../../adr/0023-persistent-object-cache.md)의 캐시가 있음 | 문서를 고친다(S0) |
| ADR-0018 `implementation: not-started` | 일부 구현됨 | 문서를 고친다(S0) |
| [지원표](../../reference/target-support.md)의 맵 순회 "—"와 값 타입 목록, [명세](../../spec/avocet-spec.ko.md)의 값 목록 | 실제 지원 범위가 더 넓다 | S5 결과로 영문·한국어를 함께 고친다 |
| [W9 스칼라 보고서](../../reports/benchmarks/0.1.4-w9-map-scalar-performance.md) 결론의 −1.1% | 같은 보고서 표는 +1.1% | 보고서를 고친다(S0) |

## 목표와 비목표

**목표**

- 구체 타입 하나의 저장 결정을 한 번만 계산하고 `check`, Cranelift, LLVM이 같은 결과를 쓴다.
- 지원 여부를 타입 이름이 아니라 레이아웃과 소유권 분류로 정한다.
- 결과를 만드는 방법을 `[]`, `get`, `remove`가 공유한다.
- 스칼라와 16바이트 이하 trivial 값에는 값별 할당, callback 호출, RC를 넣지 않는다.
- 두 백엔드가 만든 Map을 서로 읽고 고치고 해제할 수 있음을 횟수까지 검증한다.

**비목표**

- 공개 Map API, 키 타입, `ValueDescriptorV1` ABI, JSON 직렬화 범위를 바꾸지 않는다.
- Map 순회와 동등 비교를 다시 구현하지 않는다.
- List, Pool, Closure의 저장소를 옮기지 않는다.
- 상자 없는 Optional(PERF-2)과 WASM Map(WASM-1)을 구현하지 않는다.
- 연산마다 단형화한 Map 구현을 만들지 않는다.

## 제안하는 공통 아키텍처

```text
          구체 타입 V
              │
   ┌──────────▼───────────┐
   │ HIR  ValueLayouts    │  크기 · 정렬 · 표현
   └──────────┬───────────┘
   ┌──────────▼───────────┐
   │ MIR  MapValuePlan    │  레이아웃 + 해제 계획, 또는 거부 이유
   └───┬──────┬───────┬───┘
       │      │       │
     check  Cranelift  LLVM
       │      │  callback · descriptor 생성, 타입당 하나
       │      └───┬───┘
       │   ┌──────▼──────────────────────────┐
       │   │ avocet_map_*_v1                 │  값은 주소로만 전달
       │   │ NativeMap { descriptor, slots } │
       │   └─────────────────────────────────┘
       └─ 거부 이유가 있으면 E4017
```

데이터 흐름은 연산 종류와 관계없이 같다.

```text
삽입  SSA 값 ─store_layout_value→ 스택 슬롯(size, align) ─move→ Map 슬롯
조회  Map 슬롯 ─clone_into→ 스택 슬롯 ─load_layout_value→ SSA 값 ─(get)→ make_some
삭제  Map 슬롯 ─move→ 스택 슬롯 ─load_layout_value→ SSA 값 ─→ make_some
```

핵심 결정은 셋이다.

1. **결정은 하나다.** `MapValuePlan`이 유일한 분류다. 백엔드는 타입 이름을 검사하지 않는다.
2. **저장 표현은 `ValueLayouts`다.** bool은 1바이트, f32는 4바이트로 저장한다. 레지스터 표현과의 변환은 저장과 읽기 순간에만 한다.
3. **런타임은 공유하고 빠른 경로만 특수화한다.** callback이 null이면 런타임이 바이트를 복사한다.

## 계층별 책임과 인터페이스

| 계층 | 만드는 것 | 넘기는 것 | 하지 않는 것 |
| --- | --- | --- | --- |
| HIR 타입과 연산 | 구체화한 `Map<K, V>`와 결과 타입 | 타입, 소스 위치 | 저장 방식 결정 |
| `ValueLayouts` | 크기, 정렬, 표현, 필드 오프셋 | `MemoryLayout` | 소유권 판단 |
| MIR `MapValuePlan`(신규) | 레이아웃 + 해제 계획 또는 거부 이유 | 백엔드와 `check` | 명령 생성, 주소 보유 |
| MIR 소유권·CFG | 빌림, 이동, dup/drop, `make_unique` 위치 | typed 연산 | 슬롯 초기화 추적 |
| `ValueDescriptorV1` | 크기, 정렬, `clone_into`, `drop_at` | 런타임 | 슬롯 상태 저장 |
| `MapKeyKind` | 스칼라·문자열 구분 | `map_new_v1` | 값 분류 |
| 런타임 Map | 해시, 슬롯 상태, COW, 실패 정리 | 상태 코드, `out`, `found` | 타입 해석, 언어 트랩 결정 |
| Cranelift·LLVM | callback 본문, descriptor 상수, 스택 슬롯, `make_some` | v1 호출 | 지원 여부 결정 |
| 혼합 모듈 ABI | 같은 타입이면 크기·정렬·소유권 동작이 같다는 보장 | Map 포인터 | callback 주소의 동일성 보장 |
| WASM(후속) | 같은 계획으로 만든 함수 인덱스 또는 정적 분기 | 선형 메모리 주소 | 네이티브 callback 사용 |

### 핵심 자료 구조

`MapValuePlan`은 [`crates/avocet-mir`](../../../crates/avocet-mir/src/map_value.rs)에 둔다. 두 백엔드가 이미 이 crate에 의존하며 `ValueLayouts`를 볼 수 있다. 구현은 구체 타입을 인덱스로 참조하는 그래프를 사용한다. 각 노드에 저장 레이아웃, 값 표현 및 해제 분류가 있고 product의 필드 오프셋과 variant의 payload도 같은 그래프를 참조한다. 재귀 타입의 같은 구체 타입은 같은 노드를 가리킨다. 타입 인자가 계속 커지는 다형 재귀에서 계획이 끝없이 확장되지 않도록 현재 깊이 128 또는 노드 4096을 넘으면 구조적 거부 이유를 반환한다. 이 한도는 언어 전체의 타입 깊이 제한이 아니라 현재 Map 계획기의 구현 한계다.

```rust
pub struct MapValuePlan {
    pub root: ReleaseId,
    pub nodes: Vec<ReleaseNode>,       // concrete type마다 한 노드
}

pub enum ReleaseClass {
    Trivial,                           // callback 없음, 바이트 복사
    Runtime(RuntimeRelease),           // str, Map, Pool, 함수 값, Python 핸들
    List(ReleaseId),
    Product { fields: Vec<(usize, ReleaseId)> }, // 필드 오프셋과 타입
    Variant { variants: Vec<Vec<ReleaseId>> },  // 태그별 payload 타입
}

pub fn MapValuePlanner::plan(&self, ty: &Ty)
    -> Result<MapValuePlan, UnsupportedMapValue>; // 거부된 타입과 이유
```

`ReleaseClass`의 형태는 RFC-0025의 해제 계획과 같다. 이 설계는 Map만 사용자로 둔다. RFC-0025가 승인되면 다른 저장소가 같은 타입을 쓰고, 거부되면 Map 안에서만 유지한다. 새 언어 의미론이나 ABI가 없으므로 이 부분에는 새 RFC가 필요하지 않다고 본다. RFC-0008 §4가 이미 "공통 레이아웃·소유권 descriptor 생성 가능 여부"로 판정하도록 요구한다.

현재 공통 계획기가 네이티브 callback으로 표현할 수 없는 리스트 원소를 거부한다. Cranelift는 지원하는 Map 값의 callback을 그래프에서 만들고, LLVM은 Map의 저장 크기·정렬과 callback용 해제 표현을 계획에서 만든다. 전체 타입 조합에 대한 백엔드 일치 검증은 아직 완료되지 않았다. 계획의 재귀·제네릭·다중 워드 거부 검사는 [`map_value_plan_tests.rs`](../../../crates/avocet-mir/tests/map_value_plan_tests.rs), 실제 Map 실행은 [`week97_llvm_pools_maps_e2e.rs`](../../../crates/avocet-cli/tests/week97_llvm_pools_maps_e2e.rs)에서 검증한다.

런타임은 descriptor를 Map으로 옮긴다.

```rust
struct NativeMap {
    descriptor: ValueDescriptorV1,     // Map마다 하나
    key_kind: MapKeyKind,
    entries: HashMap<Key, SlotStorage>, // 엔트리: 16 + 24 = 40바이트
}
```

`SlotStorage`는 descriptor 없이는 값을 해제할 수 없다. 따라서 테이블 안의 슬롯은 항상 초기화된 상태라는 규칙을 두고, 테이블 밖으로 나온 값은 `OwnedSlot<'d> { descriptor: &'d ValueDescriptorV1, storage, initialized }`가 관리한다. 부분 복사 실패나 unwind에서도 `OwnedSlot`과 `NativeMap`의 `Drop`이 정리한다. 부분 복사본은 처음부터 `NativeMap`으로 만들어 이 정리 경로를 재사용한다.

## Value Layout과 descriptor 처리

### 타입과 descriptor의 대응

| 분류 | 예 | size/align | `clone_into` / `drop_at` | 슬롯 |
| --- | --- | --- | --- | --- |
| ZST | `unit` | 0/1 | null / null | ZeroSized |
| 좁은 trivial | `bool`, `u8`, `i32`, `f32` | 1/1, 1/1, 4/4, 4/4 | null / null | Inline |
| 한 워드 trivial | `i64`, `f64`, `Duration` | 8/8 | null / null | Inline |
| 두 워드 trivial | `Id<T>`, `Id<T>?`(niche) | 16/8 | null / null | Inline |
| 관리 포인터 | `str`, `[T]`, Map, 함수 값 | 8/8 | RC 증가 / 타입별 해제 | Inline |
| product 상자 | 레코드, 튜플 | 8/8 | 상자 RC 증가 / 마지막에 필드 해제 | Inline |
| variant 상자 | enum, `Result`, 태그 Optional | 8/8 | 상자 RC 증가 / 활성 payload만 해제 | Inline |
| 큰 값·큰 정렬 | 현재 소스 타입에는 없음 | 16바이트 초과 또는 정렬 8 초과 | 타입에 따름 | Indirect |

크기 표에 없는 타입은 없다. `ValueLayouts`가 크기를 주면 저장 정책이 정해지고, `ReleaseClass`가 나오면 callback이 정해진다. 상자 안쪽 배치는 descriptor가 아니라 해제 계획에만 나타난다. 그래서 중첩이 깊어져도 Map의 슬롯은 그대로 8바이트다.

### 생성, 재사용, 수명

- **생성:** 백엔드가 계획에서 callback 본문을 만든다. `None`이면 만들지 않는다. `Runtime`은 런타임의 공용 callback 주소를 쓴다. `Boxed`와 `List`만 본문을 생성한다.
- **중복 제거:** 키는 `(구체 타입, ABI 버전)`이다. 모듈 안에서 타입마다 descriptor 하나를 만든다. 모듈 사이에서는 합치지 않는다. 주소가 달라도 동작이 같으면 된다.
- **수명:** descriptor와 callback은 프로그램 또는 JIT 세션 끝까지 유지한다. 런타임은 descriptor 내용을 Map에 복사하므로 상수의 주소 수명에 의존하지 않지만 callback 코드의 수명에는 의존한다.
- **캐시:** 오브젝트 캐시 키는 컴파일러와 런타임 ABI 버전을 포함해야 한다. S0가 bool과 f32의 저장 크기를 바꾸므로 이전 오브젝트를 무효화하는지 확인하는 테스트를 S0에 둔다.
- **백엔드 일치:** 두 백엔드가 만든 `(size, align, clone 유무, drop 유무)`를 타입별로 비교하는 테스트를 둔다. P1은 이 테스트로 바로 드러난다.

ABI를 바꾸지 않으므로 다른 컨테이너도 이 descriptor를 쓸 수 있다. 적용은 [향후 확장성](#향후-확장성)으로 분리한다.

## 공통 원시 연산과 소유권 계약

### 원시 연산

| 연산 | 구현 | 계약 |
| --- | --- | --- |
| `clone_into(dst, src)` | descriptor callback. null이면 바이트 복사 | `dst` 미초기화 → 초기화. `src` 유지. 실패하면 `dst`는 미초기화 |
| `drop_at(slot)` | descriptor callback. null이면 없음 | 소유권 하나를 해제하고 미초기화로 만든다 |
| `move_into(dst, src)` | `size`바이트 복사. **callback을 추가하지 않는다** | `src`는 미초기화가 되고 다시 해제하지 않는다. RC 변화 없음 |
| `lookup_borrowed(map, key)` | 기존 `avocet_map_lookup_borrowed_v1` | Map이 살아 있고 변경되지 않는 동안만 유효. 복제·RC·COW 없음 |
| `make_unique(map)` | 기존 `avocet_map_cow_owned_v1` | 독점이면 그대로, 공유이면 엔트리마다 `clone_into` 1회 |
| `allocate_slot(descriptor)` | 기존 `StoredValue::uninitialized` | Indirect만 할당한다 |
| `find(map, key)` | 신규 런타임 내부 함수 | 문자열은 `Borrow<[u8]>`로 찾아 임시 키를 만들지 않는다 |

### 소유권 상태

```text
            clone_into / move_into 대상
 [미초기화] ───────────────────────────▶ [초기화: 소유자 1]
     ▲                                      │      │
     │  drop_at, 또는 move_into 원본        │      │ lookup_borrowed
     └──────────────────────────────────────┘      ▼
                                              [빌림: 소유권 변화 없음]
 Map 헤더:  독점 ──복사──▶ 공유 ──make_unique──▶ 원본 참조 −1, 새 Map 독점
```

헤더의 `ref_count`는 추가 참조 수다. 독점이면 0, 두 곳이 공유하면 1이다.

### 연산별 계약

n은 엔트리 수, k는 문자열 키 길이다. 스칼라 키는 k = 1로 본다. 시간은 평균이다.

| 연산 | 입력과 출력 | 소유권과 상태 | 할당·RC | 부재·실패 | 비용 |
| --- | --- | --- | --- | --- | --- |
| 생성 | `MapKeyKind`, descriptor → 소유 Map | 이전할 값 없음 | Map 객체 1 | 잘못된 descriptor는 `out`을 건드리지 않고 거부 | O(1) |
| 삽입·대입 | 빌린 독점 Map, 소유 키, 소유 값 | 값 이동. 중복이면 기존 키 유지, 기존 값 `drop_at` 1회 | 문자열 키 저장 1, 필요하면 테이블 확장 | preflight 실패는 호출자 소유. 진입 뒤 실패는 callee가 키와 값을 정리하고 Map은 이전 상태 | O(k), 확장 시 O(n) |
| `[]` | 빌린 Map과 키 → `V` | `clone_into` 1 | trivial이면 RC 0 | 부재는 런타임 성공 + `found=0`이고 생성 코드가 기존 트랩을 낸다 | O(k) |
| `get` | 위와 같음 → `V?` | `[]`과 같고 `make_some`이 값을 이동 | niche면 0, 태그 상자면 1 | 부재는 `none` | O(k) |
| `contains` | 빌린 Map과 키 → bool | 값에 접근하지 않음 | 0 | `false` | O(k) |
| `remove` | 빌린 독점 Map, 빌린 키 → `V?` | 슬롯에서 값 이동, 저장된 키 해제 | 복제 0. `make_some`은 `get`과 같음 | 부재는 `none`, Map 변화 없음 | O(k) |
| `keys` | 빌린 Map → 소유 목록 | 문자열은 키마다 새 소유 문자열 | 목록 1 + 문자열 n | 빈 목록 | O(n + 키 바이트) |
| `len` | 빌린 Map → `i64` | 변화 없음 | 0 | — | O(1) |
| 순회 | [RFC-0018](../../rfcs/0018-common-iteration-design.md)을 따른다 | 빌림 | 항목별 0이 계약 | 조기 종료에도 `iter_end` | O(n) |
| 복사 | 빌린 Map → 소유 Map | 언어의 값 복사는 헤더 RC만 증가 | 할당 0, RC +1 | — | O(1) |
| COW | 소유 Map → 독점 Map | 공유일 때만 테이블 복사, 입력 참조 1개 소비 | Map 1, 테이블 1, 문자열 키 n, 값마다 `clone_into` 1 | 실패하면 입력과 부분 복사본을 callee가 정리 | 독점 O(1), 공유 O(n + 키 바이트) |
| 해제 | 소유 Map | 마지막 참조에서 엔트리마다 `drop_at` 1 | 할당 없음 | 깊은 해제는 [지연 해제](deferred-drop.md) | 마지막 O(n) |
| 구조적 동등 비교 | [RFC-0019](../../rfcs/0019-structural-value-comparison.md)를 따른다 | 빌린 순회와 빌린 조회 | 할당 0이 계약 | 부재는 `false` | O(n) × 값 비교 |

변경 연산 앞의 `make_unique`는 MIR이 넣고 런타임은 독점을 가정한다. 임시 키와 임시 값의 해제 위치도 MIR이 정한다. 추가 공간은 표의 할당을 빼면 모두 O(1)이다.

### 공통 하강

`get`과 `remove`는 호출하는 런타임 함수만 다르다. `[]`는 `make_some` 대신 부재 트랩을 쓴다.

```text
lower_map_read(op, map, key, V, result_ty):
    plan  = map_value_plan(V)                    # check에서 이미 성공
    slot  = stack_slot(plan.layout.size, plan.layout.align)
    found = stack_slot(1, 1)
    status = call op.runtime_fn(map, key, slot, found)
    trap_unless(status == 0, Invariant)
    if load(found):
        v = load_layout_value(slot, V)           # bool 1바이트, f32 4바이트
        return op == Index ? v : make_some(result_ty, v)
    return op == Index ? trap(missing_key) : none(result_ty)

lower_map_insert(map, key, value, V):
    slot = stack_slot(plan.layout.size, plan.layout.align)
    store_layout_value(slot, value, V)
    status = call avocet_map_insert_owned_v1(map, key, slot)
    trap_unless(status == 0, Invariant)
```

## 중첩 Optional 및 복합 타입 처리

### `Id<T>??`가 막히는 위치

| 계층 | `Id<T>?` | `Id<T>??` |
| --- | --- | --- |
| 타입 | `Optional(Id)` | `Optional(Optional(Id))`. 정상으로 표현된다 |
| 레이아웃 | niche, 16/8 | 상자 포인터, 8/8. 정상 |
| niche | 0을 `none`으로 쓴다 | 0은 이미 안쪽 `none`이다. 바깥에 쓸 수 없으므로 상자가 필요하다 |
| 태그 상자 | 쓰지 않음 | **`tag 8 + payload 8`. 16바이트 payload를 담을 자리가 없다** |
| 소유권 분류 | trivial | `payload_kind`가 `Id`를 제외해 계획을 못 만든다 |
| 하강 | 지원 | Cranelift가 `E4017`. LLVM도 `avocet_tagged_new1`에 `i64` 하나만 넘긴다 |
| 네이티브 ABI | 두 워드 | 포인터 한 워드. 바꿀 것이 없다 |

### 공통 구조 규칙

특정 타입 예외 대신 태그 상자의 배치를 payload 크기로 정한다.

```text
box_layout(payloads) = { payload_offset: 8,
                         size: 8 + max(round_up(size(p), 8)),
                         align: 8 }

make_some(Optional<V>, v):
    if is_niche_optional(Optional<V>): return v
    box = tagged_new(tag = 1, box_layout([V]).size)
    store_layout_value(box + 8, v, V)      # 기존 상자의 한 워드 인코딩 유지
    return box
```

- 한 워드 이하 payload의 상자는 지금처럼 16바이트이고 비트 배치도 같다. 기존 값의 표현과 성능은 바뀌지 않는다.
- `Id<T>?`를 담는 상자는 24바이트다. `get` 적중마다 할당은 1회로, 다른 태그 Optional과 같다.
- payload 정렬이 8을 넘는 타입은 현재 없다. 생기면 `box_layout`이 거부한다.

| 값 | 표현 | 뜻 |
| --- | --- | --- |
| `none` | null | 키가 없음 |
| `Some(none)` | 상자, payload 16바이트가 0 | 키가 있고 저장된 값이 `none` |
| `Some(Some(id))` | 상자, payload가 `id` | 키가 있고 값이 있음 |

`Option<i64?>`가 이미 같은 방식으로 세 값을 두 백엔드에서 구분한다(실측). 새 규칙은 이 방식을 두 워드로 넓힌다. `get`과 `remove`는 같은 `make_some`을 쓴다.

### 영향 범위

| 대상 | 영향 |
| --- | --- |
| 생성 | 태그 상자를 만드는 모든 위치. `avocet_tagged_new1` 호출은 한 워드에서 유지한다 |
| 해제·재사용 | 상수 16을 쓰는 Cranelift 여섯 곳과 LLVM `fixed_box_size`, FBIP의 크기 일치 조건 |
| 패턴 매칭 | payload 읽기에서 두 워드를 읽어야 한다 |
| 튜플·enum payload | 오프셋을 누적으로 계산해야 한다. `(Id<T>, i64)`에는 필요하지만 `Id<T>??`에는 필요하지 않다 |
| 호환성 | 공개 API와 함수 ABI는 그대로다. 이전 캐시 오브젝트와 섞을 수 없다 |
| 동등 비교 | Optional payload 비교가 두 워드를 지원해야 한다 |

이 규칙은 미승인 RFC-0025 §2와 같다. RFC-0008은 Map의 저장과 ABI만 다루므로 모든 Optional 상자에 영향을 주는 변경의 근거가 되지 못한다. 그래서 이 단계(S4)는 [결정 D2](#위험과-미해결-질문)가 난 뒤에만 시작한다.

### 복합 타입의 재귀 규칙

- product: 필드 중 하나라도 계획이 없으면 전체를 거부하고 그 필드의 이유를 전한다.
- variant: 태그를 읽고 활성 payload만 방문한다. 비활성 영역과 padding은 읽지 않는다.
- 재귀 레코드: `Boxed(TypeId)`가 번호로 자신을 가리키므로 계획이 유한하다. 해제는 지연 목록을 쓴다.
- 중첩 컨테이너: 바깥 Map은 안쪽 컨테이너의 RC만 늘린다. 안쪽 원소는 방문하지 않는다.

## Invariants

| ID | 불변식 | 보장하는 계층 | 검증 |
| --- | --- | --- | --- |
| I1 | 모든 살아 있는 값에는 유효한 레이아웃과 descriptor가 있다 | `MapValuePlan`, `map_new_v1` | 백엔드 descriptor 비교, 잘못된 descriptor 거부 |
| I2 | 미초기화 값을 복제하거나 해제하지 않는다 | 런타임 `OwnedSlot` | 상태 전이 단위 테스트, ASAN |
| I3 | 이동한 원본을 다시 해제하지 않는다 | 런타임 `move_into`, MIR | 횟수 callback, 엄격 감사 |
| I4 | variant는 활성 payload만 해제한다 | 백엔드 callback | variant별 픽스처 |
| I5 | padding과 비활성 바이트는 소유 값이 아니다 | `load/store_layout_value` | 쓰레기 값으로 채운 슬롯 테스트(P1 회귀) |
| I6 | 빌린 조회는 복제·RC·COW를 하지 않는다 | 런타임 | 횟수 0 확인 |
| I7 | 소유 조회는 소유권을 정확히 하나 만든다 | descriptor `clone_into` | `get`당 복제 1 |
| I8 | 삭제는 저장된 소유권을 결과로 옮긴다 | 런타임 `remove` | 복제 0 |
| I9 | 교체는 이전 값을 정확히 한 번 해제한다 | 런타임 `insert` | 해제 1 |
| I10 | 공유 Map을 고칠 때만 복사한다 | MIR `make_unique`, 런타임 | 독점 COW 0, 공유 COW 1 |
| I11 | 스냅샷의 내용은 바뀌지 않는다 | COW | 참조 모델 비교 |
| I12 | descriptor와 callback은 Map보다 오래 산다 | 백엔드, JIT 세션 | 세션 종료 순서 테스트 |
| I13 | 실패와 조기 종료에서도 기존 트랩·정리 계약을 지킨다 | 런타임, 생성 코드 | 할당·복제 실패 주입, 부재 키 트랩 |
| I14 | 같은 타입의 `(size, align, callback 유무)`는 만든 쪽과 관계없이 같다 | `MapValuePlan` | 백엔드·JSON 비교 테스트 |
| I15 | `check`가 통과한 Map 값은 코드 생성에서 거부되지 않는다 | 같은 계획 함수 | 전체 타입 표의 `check`·`build` 일치 |

저장 계약의 세부 불변식은 [범용 Map 값 저장](generic-map-value-storage.md#invariants)을 따른다.

## 백엔드와 혼합 실행 ABI

| 항목 | Cranelift | LLVM |
| --- | --- | --- |
| descriptor | 타입당 데이터 객체 하나로 바꾼다. 지금은 리터럴마다 만든다 | 모듈 상수. 지금 방식을 유지한다 |
| 값 이동 | `store/load_layout_value` | 계획의 레이아웃으로 `alloca`와 `load/store`. 문자열 표를 없앤다 |
| 결과 | `make_some` 하나 | `get`과 `remove`가 공유하는 `make_some` 하나 |
| COW | `avocet_map_copy_v1` 뒤 이전 참조 해제 | `avocet_map_cow_owned_v1`로 옮긴다 |

혼합 실행의 계약은 "Map은 만든 쪽의 callback을 갖고 다니고, 쓰는 쪽은 레이아웃만 맞추면 된다"이다. 값의 복제와 해제는 항상 런타임이 Map에 저장된 callback으로 한다. 따라서 필요한 조건은 I14 하나다.

### 예상 횟수와 실측

n은 엔트리 수다. 복제·해제는 descriptor callback 호출 수이고, trivial 값은 callback이 null이므로 모두 0이다.

| 경계 | Map 참조 변화 | 복제 | 해제 | COW | 런타임 실측 | 생성 코드의 혼합 실측 (`0.1.5-w7`) |
| --- | --- | --- | --- | --- | --- | --- |
| 빌린 매개변수로 읽기만 | 0 | 0 | 0 | 0 | 일치 (`values.rs`) | 일치 (`b1`, JIT·Debug·LLVM·양방향 혼합) |
| 소유 매개변수로 이동 | 0 | 0 | 0 | 0 | 일치 (`values.rs`) | 일치 (`b2`, JIT·Debug·LLVM·양방향 혼합) |
| Map 반환 | 0 | 0 | 0 | 0 | 일치 (`values.rs`) | 일치 (`b3`, JIT·Debug·LLVM·양방향 혼합) |
| `get`·`[]` 적중 뒤 결과 버림 | 0 | 1 | 1 | 0 | 복제 1, 일치 | 일치 (`b4`, 적중 2→복제 2·부재 0·`live_objects=0`) |
| `remove` 적중 뒤 결과 버림 | 0 | 0 | 1 | 0 | 복제 0·이동 1, 일치 | 일치 (`b5`, 복제 0·이동 +1·`live_objects=0`) |
| 독점 Map에 교체 대입 | 0 | 0 | 1 | 0 | 교체 1·해제 1, 일치 | 일치 (`b6`, COW 0·교체 1·이전 값 해제 1) |
| 공유 Map에 새 키 대입 | 원본 −1 | n | 0 | 1 | n = 2에서 복제 2, 일치 | 일치 (`b7`·`rec`·`i64`·혼합 워크스페이스, `n=2` 복제 2·COW 1) |
| 마지막 해제 | −1 | 0 | n | 0 | 일치 | 일치 (`map_final_drops == map_news + map_copies`, `live_objects=0`) |

값 종류별로 복제 한 번의 뜻은 다르다. `i64`, `bool`, `f32`, `Id<T>`는 바이트 복사(`trivial_clones`)이고 callback 호출은 0이며, `str`, 레코드, `{i64: str}`은 해당 객체의 RC +1이다. 상자 안쪽 필드의 RC는 바뀌지 않는다.

생성 코드의 횟수는 런타임이 callback을 부르는 지점에 테스트 전용 `map-counters` cargo feature 기반 스레드 카운터(`MapOwnershipStats`)를 두어 잰다. `AllocStats`와 같은 방식이며 어느 백엔드의 callback이든 한 곳에서 센다. release 런타임에는 feature가 비활성화되어 비용이 없다. 검증 단위는 둘이다.

- **함수 단위:** [`week97_llvm_pools_maps_e2e.rs`](../../../crates/avocet-cli/tests/week97_llvm_pools_maps_e2e.rs) 및 [`map_ownership_e2e.rs`](../../../crates/avocet-cli/tests/map_ownership_e2e.rs)의 `generated_code_and_mixed_boundaries_match_expected_ownership_counts`
- **모듈·패키지 단위:** [`week94_llvm_workspace_e2e.rs`](../../../crates/avocet-cli/tests/week94_llvm_workspace_e2e.rs), [`map_mixed`](../../../tests/workspaces/map_mixed/Avocet.toml) workspace 및 [`map_ownership_e2e.rs`](../../../crates/avocet-cli/tests/map_ownership_e2e.rs)의 `mixed_workspace_package_boundaries_match_expected_ownership_counts`. 두 방향 모두 LLVM이 선택한 함수·모듈 수와 정확한 카운터를 함께 고정한다

## 대안 비교와 설계 결정

| 기준 | A. 현재 구조에서 점진 정리 | B. 런타임 descriptor만 | C. 컴파일러 typed callback | D. 연산 단형화 | **E. 공유 런타임 + 계획 기반 callback + 빠른 경로** |
| --- | --- | --- | --- | --- | --- |
| 구현 복잡도 | 낮음, 타입마다 반복 | 중간. 런타임이 타입을 해석 | 중간 | 높음 | 중간 |
| 중복 | 남음 | 백엔드는 줄고 런타임에 해석기 | 분류가 둘이면 남음 | 백엔드마다 Map 구현 | 분류 하나 |
| 컴파일 시간·코드 크기 | 현재 수준 | 가장 작음 | 타입당 callback 2개 이하 | 타입 × 연산 | C와 같고 trivial은 0 |
| 실행 속도 | 현재 수준 | 해석 비용 | 간접 호출 1회 | 가장 빠를 수 있음 | trivial은 간접 호출 없음 |
| 메모리 | 88바이트 유지 | 줄일 수 있음 | 줄일 수 있음 | 가장 작음 | 40바이트 |
| 소유권 안전성 | P1류 재발 | 규칙이 한 곳 | 백엔드별 검증 필요 | 상태 처리가 분산 | 상태는 런타임, 타입은 계획 |
| 혼합 백엔드 | 약함 | 좋음 | 좋음 | 테이블 배치까지 ABI가 됨 | 좋음 |
| 테스트·유지 비용 | 조합마다 증가 | 해석기 검증 | 표현 분류로 유한 | 가장 큼 | 표현 분류로 유한 |
| 확장성 | 낮음 | WASM에 유리 | 좋음 | 낮음 | 좋음 |

**결정은 E다.** 이미 구현된 `ValueDescriptorV1`과 `_v1` 함수를 유지하고, 문제의 원인인 분류 중복만 없앤다. 레이아웃 기반 재귀는 별도 대안이 아니라 E의 계획 계산 방법으로 쓴다.

- **A를 고르지 않는 이유:** P1과 P3가 바로 이 구조에서 생겼다. 다만 이관은 A처럼 작은 단계로 한다.
- **B를 고르지 않는 이유:** 런타임이 타입 구조를 해석하면 RFC-0008의 "런타임이 내부 타입 객체에 의존하지 않는다"와 가까이 충돌하고, 상자 배치 지식이 한 곳 더 생긴다.
- **C 단독을 고르지 않는 이유:** callback만 정하면 분류와 저장 크기의 불일치를 막지 못한다. LLVM이 이미 C 상태지만 P1이 있다.
- **D를 고르지 않는 이유:** 스칼라 조회의 측정값은 기준선과 1% 안팎의 차이다. 해시 테이블 배치를 ABI로 굳힐 근거가 없다.

## 유한 검증 행렬

### 대표를 고른 근거

Map 구현이 관찰하는 값의 성질은 다섯 가지다. 크기 분류, 메모리와 SSA 표현의 차이, 복제·해제 분류, 결과 Optional의 표현, payload 구조다. 이 조합이 같으면 Map 코드의 경로가 같다. 크기만 같고 하나라도 다르면 따로 검증한다.

| ID | 대표 타입 | 구별하는 성질 |
| --- | --- | --- |
| T1 | `i64` | 한 워드 정수, trivial |
| T2 | `bool` | 1바이트, SSA와 메모리 폭이 다름 |
| T3 | `f32` | 4바이트, 부동소수점 레지스터 |
| T4 | `i32`, `u8` | 좁은 정수, 부호 확장과 0 확장 |
| T5 | `f64` | 한 워드, 부동소수점 레지스터 |
| T6 | `unit` | ZST |
| T7 | `str` | 관리 포인터, 런타임 해제 |
| T8 | `{x: i64, name: str}` 레코드 | product 상자 |
| T9 | `(i64, str)` | 튜플의 별도 하강 |
| T10 | `enum {Red, Num(i64), Txt(str)}` | variant마다 크기와 소유권이 다름 |
| T11 | `Result<i64, str>` | 두 payload의 소유권이 다름 |
| T12 | `str?`, `i64?` | 태그 Optional, 관리·trivial payload |
| T13 | `Option<i64?>` | 중첩 태그 |
| T14 | `[str]`, `[레코드]` | 리스트의 런타임 해제와 생성된 원소 해제 |
| T15 | `{i64: str}` | 중첩 Map |
| T16 | 함수 값 | 클로저 해제 |
| T17 | `Id<T>` | 두 워드 trivial, 결과가 niche |
| T18 | `Id<T>?` | 두 워드 niche, 결과가 두 워드 payload 상자 |
| T19 | 재귀 레코드 | 지연 해제 |
| T20 | `Gen<i64>`, `Gen<str>` | 제네릭 치환 |
| T21 | `time.Duration` | 이름 있는 trivial 표준 타입 |
| T22 | `[[str]]` | 중첩 리스트 해제 |
| T23 | 32바이트, 16 정렬 | Indirect. 소스 타입이 없어 런타임 단위 테스트만 |

연산 묶음은 다음과 같다. 타입마다 픽스처 하나가 묶음 전체를 실행한다.

| ID | 연산 |
| --- | --- |
| O1 | 생성, 새 키 삽입, `len` |
| O2 | `[]` 적중, 부재 트랩 |
| O3 | `get` 적중·부재, 저장된 `none` |
| O4 | `contains` 적중·부재 |
| O5 | 교체 대입 |
| O6 | `remove` 적중·부재 |
| O7 | 스냅샷 뒤 변경, 원본 확인 |
| O8 | 결과가 Map보다 오래 생존, 마지막 해제, 조기 반환 |
| O9 | 테이블 재배치(64개 이상) |

실행 방식은 JIT 엄격 감사, Debug, 실제 LLVM Release, Cranelift→LLVM, LLVM→Cranelift의 다섯 가지다. 소스 타입 T1~T22가 모두 다섯 방식을 거친다. 키는 값과 독립된 경로이므로 `i64`, `bool`, `str` 키를 T1과 T7에서만 곱한다. 문자열 키는 같은 내용의 다른 객체를 반드시 포함한다. 이 독립성은 `NativeMap`이 키와 값을 따로 다루는 데 근거하며, 이 구조가 바뀌면 행렬을 다시 정한다.

### 현재 상태

`0.1.5-w7` 기준 [`map_matrix_e2e.rs`](../../../crates/avocet-cli/tests/map_matrix_e2e.rs) 및 [`map_ownership_e2e.rs`](../../../crates/avocet-cli/tests/map_ownership_e2e.rs)의 자동 검증 결과(`AVOCET_TEST_REQUIRE_LLVM=1`)다.

| 상태 | 타입 | 근거 |
| --- | --- | --- |
| 통과(`O1`~`O9` × 5개 실행 방식) | T1~T22 전체(26개 구체 항목: `i64`, `bool`, `f32`, `i32`, `u8`, `f64`, `unit`, `str`, `Rec`, `(i64, str)`, `Choice`, `Result<i64, str>`, `str?`, `i64?`, `(i64?)?`, `[str]`, `[Rec]`, `{i64: str}`, `fn(i64) -> i64`, `Id<Item>`, `Id<Item>?`, `Chain`, `Gen<i64>`, `Gen<str>`, `time.Duration`, `[[str]]`) | `map_matrix_e2e.rs` (`matrix_batch1..3`, `o2_missing_map_key_traps`, `key_kinds_matrix`, `mixed_workspace_package_boundaries`) |
| 통과(소유권 계측·속성·차등·실패 주입) | 함수·패키지 혼합 경계 카운터(`B1`~`B7`, `Rec`, `i64`), 33개 레이아웃 256케이스 런타임 `proptest` + OOM/clone/preflight 실패 주입, 256케이스 MIR 계획 `proptest`, 32케이스 컴파일러 타입·연산열 차등 `proptest`, `E3099`/`E4017` 실패 차등 | `values.rs`, `rt_map_storage_tests.rs`, `map_value_plan_tests.rs`, `map_ownership_e2e.rs` (`--features map-counters`) |
| 런타임 전용 통과 | T23 (32바이트, 16 정렬 Indirect) | `avocet-rt` (`values.rs`, `rt_map_storage_tests.rs`) — 직접 소스 타입 없음 |
| 승인된 미지원(`E4017`, `check`/`run`/`build` 일치) | 다중 워드 enum payload(`Wrap(Id<i64>)`), `[{i64: str}]`, `fn(u64) -> ()`, WASM-1 Map 순회·enumerate | `map_matrix_e2e.rs`, `map_ownership_e2e.rs` |
| 미실행(후속 단계) | Linux 교차 호스트 PERF-5, ASAN/LSan 및 명세·지원표 동기화(`w9`~`w10`) | `0.1.5-w9`~`w10`에서 검증 |

## 테스트 자동화 및 검증 계획

### 계층

| 계층 | 내용 | 재사용 |
| --- | --- | --- |
| 런타임 단위 | 슬롯 상태, 실패 주입, 횟수, ZST, Indirect, 40바이트 엔트리 크기 고정 | `map_descriptor_tests` |
| 런타임 속성 | 무작위 연산열을 참조 모델과 비교 | workspace의 `proptest` 1.6. `avocet-rt`의 dev 의존성에 추가 |
| 계획 단위 | 타입 표의 계획·거부 이유, 백엔드 descriptor 비교 | `avocet-mir`의 기존 테스트 |
| 컴파일러 속성 | 타입을 생성해 `check`와 `build`의 일치, 픽스처 실행 | 위와 같음 |
| E2E 차등 | T × O 픽스처를 다섯 방식으로 실행 | week97, week94, week85 |
| 메모리 안전 | 엄격 감사, ASAN, LSan | `sanitizer-audit` 작업 |

### 속성 기반 테스트

- **레이아웃 생성기:** 크기 {0, 1, 2, 4, 8, 12, 16, 24, 32}, 정렬 {1, 2, 4, 8, 16} 중 유효한 조합, callback 유무.
- **타입 생성기:** T1~T22를 잎으로 두고 레코드·튜플·enum·Optional·`Result`·List·Map을 깊이 3까지 감싼다. 계획이 거부한 타입은 `check`도 같은 이유로 거부하는지만 본다.
- **연산열 생성기:** 삽입, 교체, 조회, 삭제, `contains`, 스냅샷, 스냅샷 해제를 최대 64개. 키는 충돌이 자주 나도록 8개 안에서 고른다.
- **참조 모델:** `BTreeMap<Key, u64>`와 스냅샷 목록. 각 단계에서 내용, `len`, 살아 있는 값의 수를 비교한다. 살아 있는 값의 수는 모델의 엔트리 합과 같아야 한다.
- **실패 주입:** n번째 `clone_into`를 실패시키고 I13을 확인한다.
- **축소와 재현:** `proptest`의 축소를 쓰고 실패 seed는 `proptest-regressions`에 저장해 커밋한다. 출력에 타입, 연산열, seed를 넣는다.
- **횟수:** PR에서는 런타임 256개, 컴파일러 32개를 제안한다. nightly는 각각 10배다. 도입할 때 시간을 재서 PR 검증 시간이 과도하면 줄인다. 이 수치는 측정 전 제안이다.

### 컴파일러와 E2E

- LLVM 픽스처는 선택된 함수 수와 IR의 v1 호출을 함께 확인한다. 의도하지 않은 Cranelift 전환은 실패다.
- Clang이 없어 LLVM을 실행하지 못하면 통과가 아니라 건너뜀으로 보고한다. 릴리스 작업에서는 건너뜀을 실패로 처리한다.
- 픽스처는 템플릿 하나와 타입 표로 생성한다. 타입 추가는 표의 한 줄이다.

### 메모리 안전성의 한계

ASAN은 Rust 런타임과 테스트만 계측한다. Cranelift와 LLVM이 만든 코드의 직접 load/store는 계측되지 않는다. 런타임 함수 안에서 일어난 오류와 할당 오류만 잡는다.

| 보완 | 잡는 것 | 비용 |
| --- | --- | --- |
| LLVM 함수에 `sanitize_address` 속성을 붙이고 Clang의 `-fsanitize=address`로 빌드 | LLVM 생성 코드의 힙·스택 접근 | 별도 빌드 설정. nightly 전용 |
| 슬롯을 미리 쓰레기 값으로 채우는 테스트 모드 | P1 같은 초기화되지 않은 바이트 읽기 | 런타임 테스트 feature. PR에서 가능 |
| 스택 슬롯 앞뒤의 canary | Cranelift 슬롯 넘침 | 테스트용 코드 생성 옵션. 필요할 때만 |

0.1.4-w9의 ASAN 실행은 `detect_leaks=0`이었다. LSan은 ptrace가 제한된 환경에서 동작하지 않는다. 기능 구현과 병렬로 ptrace가 허용되는 CI 작업에서 같은 테스트를 실행하고, 그때까지 LSan은 미실행으로 기록한다.

### 단계별 검증 범위

| 시점 | 실행 |
| --- | --- |
| 개발 중 | 해당 crate 단위 테스트, `cargo check`, 해당 타입 픽스처 하나 |
| 단계 완료 | 컴파일러 통합 테스트, week85·94·97 E2E |
| 병합 전 | 전체 네이티브 회귀와 엄격 할당 감사 |
| nightly | ASAN, LSan, 긴 속성 테스트 |
| 0.1.5-w8~w9 완료 후보 | PERF-5·메모리 안전성 전체 |
| 0.1.5-w10 | Linux·Windows 통합 게이트 |

실행하지 못한 항목은 이유와 함께 미실행으로 적는다.

## 성능 및 메모리 게이트

### 기존 결과

| 측정 | 결과 |
| --- | --- |
| [insert + lookup](../../reports/benchmarks/0.1.4-w9-map-scalar-performance.md), 30회 교대 | 100k +1.1%, 1m −0.2% |
| [순수 lookup](../../reports/benchmarks/0.1.4-w9-map-lookup-performance.md), 30회 교대 | 100k +0.8%, 1m +0.9% |
| 프로세스 최대 RSS | 약 20MiB, 270MiB |

RSS는 프로세스 전체 값이므로 Map 메모리의 근거로 쓰지 않는다.

### 측정 항목

| 항목 | 방법 |
| --- | --- |
| 순수 조회, 삽입, 삭제 시간 | 준비 구간을 뺀 연산당 ns |
| Avocet 힙 할당 | `AllocStats` |
| 해시 테이블 할당 | 계수 할당기. Avocet 할당과 따로 보고 |
| 엔트리 크기, payload 위치 | `size_of` 단위 테스트, Inline/Indirect |
| 용량과 load factor | `capacity`, `len` |
| 원소당 바이트 | Map이 소유한 live 바이트 / n |
| 복제·해제·COW·RC | 테스트용 카운터 |
| 프로세스 RSS | 참고값 |

워크로드는 RFC-0008의 여덟 개(`map_scalar_insert`, `map_scalar_lookup`, `map_string_lookup`, `map_record_insert`, `map_optional_lookup`, `map_cow_clone`, `map_nested_drop`, `map_memory_usage`)다. 같은 해시 함수와 용량을 쓰는 Rust `HashMap`을 대조군으로 둔다. Linux와 Windows에서 각각 재고 서로 비교하지 않는다. 측정 규칙은 [성능 목표](../../quality/performance-targets.md)를 따른다.

### 허용 기준

Map 전용 수치 기준은 아직 없다. RFC-0008은 기준선을 잰 뒤 승인하도록 정했다. PERF-5의 기존 조건은 [맵 읽기 벤치마크의 모든 함수가 LLVM을 사용하는 것](../../roadmap/milestone-0.1.md)이다. 아래는 **승인이 필요한 제안**이다.

| 항목 | 제안 | 근거 |
| --- | --- | --- |
| 시간 | 단계 전후 중앙값 회귀 5% 이내. 10%를 넘으면 실패 | RFC-0018이 순회에 쓰는 기준과 같음. 두 기존 측정의 변화는 1.1% 이하 |
| 스칼라·`Id` 값별 할당 | 0 | RFC-0008의 기존 요구 |
| 문자열 키 `get`·`contains`·`remove`의 임시 할당 | 0 | 빌린 조회가 이미 0 |
| 16바이트 이하 값의 엔트리 크기 | 40바이트 이하(64비트) | 키 16 + 슬롯 24 |
| 원소당 바이트 | 1m `i64`에서 현재의 50% 이하 | 복제 모델 86.0 / 186.6 = 46%(실측) |

### 기대 효과

| 항목 | 현재(실측) | 설계 예상 |
| --- | --- | --- |
| 엔트리 | 88바이트 | 40바이트 |
| 1m `i64`의 원소당 바이트 | 186.7 | 약 86. 같은 배치의 Rust 복제 모델에서 잰 값 |
| 1m 생성 중 최대 증가 | 280MB | 약 129MB. 위와 같은 모델 |
| 문자열 키 `get` 할당 | 1 | 0 |
| 문자열 키 `get` 시간 | 31.6ns | 19~32ns 사이. 값 복제가 있으므로 빌린 조회보다는 느리다 |
| 리터럴 3개의 Cranelift callback 함수 | 17 | 타입당 하나로 줄어 7개 안팎 |

## 단계별 구현 및 마이그레이션

0.1.4-w9의 기존 구현과 테스트는 유지한다. 단계마다 따로 병합하고 되돌릴 수 있다.

| 단계 | 목표 | 의존 | 난이도·위험 | 0.1.5 필수 |
| --- | --- | --- | --- | --- |
| S0 | 저장 크기 통일, P1·P2 수정 | — | 낮음·낮음 | 예 |
| S1 | `MapValuePlan` 도입 | S0, D1 | 중간·중간 | 예 |
| S2 | 백엔드 하강 공통화, 이전 함수 제거 | S1 | 중간·중간 | 예 |
| S3 | 엔트리 축소, 할당 없는 문자열 조회 | S0 | 중간·중간 | 예(D4) |
| S4 | 두 워드 payload 상자 | S1, **D2** | 높음·높음 | D2에 따름 |
| S5 | 행렬, 속성 테스트, 횟수 검증 | S0부터 병렬 | 중간·낮음 | 예 |
| S6 | PERF-5와 문서 동기화 | S2, S3, S5, D3 | 낮음·중간 | 예 |

S3는 런타임 내부만 바꾸므로 S1·S2와 병렬로 할 수 있다.

### S0. 저장 크기 통일

- **수정:** `values.rs`의 legacy 스칼라 descriptor 사용처, Cranelift `jit.rs`의 Map 생성·조회·대입, `json.rs`와 `read_word` 사용처. 크기는 `ValueLayouts`를 따른다. Cranelift는 기존 runtime factory의 소유권 callback을 유지하되 크기·정렬은 구체 layout에서 만든다. JSON은 schema의 저장 크기·정렬을 descriptor에 적용한다.
- **재사용:** `load_layout_value`, `store_layout_value`.
- **회귀:** 함수·모듈 단위 양방향 `bool`·`f32`, `json.decode<{str: bool}>`의 LLVM Release, 쓰레기 값 슬롯 테스트.
- **완료:** P1과 P2의 재현이 네 방향에서 모두 맞는다. 스칼라 벤치마크에 회귀가 없다. 이전 캐시 오브젝트를 재사용하지 않는다. 위 불일치 표에서 S0로 적은 문서를 고친다.

### S1. 저장 결정의 단일화

- **수정:** `avocet-mir`에 계획 추가. `map_value_supported`, `map_optional_described`, `map_inline_layout`, `map_value_layout`이 계획을 읽게 한 뒤 제거한다. `check`가 같은 함수를 부른다.
- **제거되는 중복:** 저장 가능 여부, 크기, 해제 분류. `value_kind`는 클로저에서 계속 쓰므로 Map 사용처만 없앤다.
- **회귀:** 타입 표 전체의 `check`·`build` 일치(P3), 좁은 정수와 `Duration`, P4.
- **완료:** Map 하강에 타입 이름 비교가 없다. I14와 I15 테스트가 통과한다. 이전에 되던 타입을 거부하지 않는다.

### S2. 백엔드 하강 공통화

- **수정:** Cranelift의 생성·대입 세 갈래를 `lower_map_insert` 하나로, LLVM의 `get`·`remove`를 `lower_map_read` 하나로 합친다. LLVM COW를 `avocet_map_cow_owned_v1`로 옮긴다. Cranelift descriptor를 타입당 하나로 만든다.
- **제거:** 호출자가 없어진 `avocet_map_new/insert/get/copy`, `avocet_cow_map`, 타입별 descriptor factory. RFC-0008 §5의 이관 계약을 따른다.
- **회귀:** 기존 Map 픽스처 전체, LLVM IR의 v1 호출 확인, 심볼 목록 테스트.
- **완료:** 생성 코드에 이전 Map 함수 호출이 없다. 리터럴 수가 늘어도 callback 수가 늘지 않는다.

### S3. 런타임 저장소

- **수정:** `values.rs`의 `NativeMap`, `StoredValue`, `key()`. ABI는 바꾸지 않는다.
- **회귀:** 기존 `map_descriptor_tests` 전체, 부분 복사 실패, 재배치, 연산열 속성 테스트.
- **성능·메모리:** 엔트리 크기 고정 테스트, 조회·삽입·COW 시간, 할당 수.
- **완료:** 40바이트 엔트리, 문자열 조회 할당 0, 시간 기준 통과. 조회가 `SlotStorage` 분기 때문에 느려지면 Map 단위로 저장 정책을 고르는 방안을 측정해 비교한다.

### S4. 두 워드 payload 상자

- **수정:** Cranelift의 상수 16 여섯 곳과 상자 생성·읽기, LLVM `fixed_box_size`와 상자 하강, FBIP 크기 조건, Optional 동등 비교.
- **회귀:** Map 없는 `Option<Id<T>?>`, `Id<T>??`의 세 값, `get`·`remove`, 기존 16바이트 상자의 IR 불변. `nested_optional_id_map_get_reports_the_current_native_limit`은 성공 테스트로 바꾼다.
- **완료:** T18이 다섯 방식을 모두 통과하고 한 워드 상자의 크기와 코드가 바뀌지 않는다. 튜플·enum·`Result`의 두 워드 payload는 D2에서 포함 여부를 정한다.

### S5. 검증 행렬

- **수정:** 픽스처 템플릿과 타입 표, 카운터 feature, `avocet-rt`의 속성 테스트, `map_mixed` 확장.
- **순서:** 행렬 틀과 T1~T3을 S0와 함께 넣고, 이후 단계가 타입을 추가한다. 속성 테스트는 런타임부터 시작하고 컴파일러 타입 생성은 S1 뒤에 넣는다.
- **완료:** 모든 칸이 통과, 승인된 `E4017`, 이유가 있는 미실행 중 하나다. 혼합 횟수 표의 "미측정"이 실측으로 바뀐다.

### S6. 성능 게이트와 문서

- **수정:** 벤치마크 여덟 개와 Rust 대조군, 보고서, 명세(영문·한국어), 지원표, [범용 Map 값 저장](generic-map-value-storage.md)의 구현 상태.
- **완료:** D3에서 승인한 기준으로 Linux와 Windows의 판정이 있다. 실행하지 못한 플랫폼은 통과로 적지 않는다.

### 0.1.5 이후로 분리

빌린 Map 순회(RFC-0018), `map[k].field`의 빌린 투영, 부재 분기와 결합해 `Some` 상자를 없애는 최적화, List·Pool·Closure의 descriptor 이관, 상자 없는 Optional, WASM Map.

## 0.1.5 완료 조건

일정의 단일 출처는 [0.1.5 일정](../../roadmap/schedule-0.1.5.md)이다. 아래는 그 항목을 이 설계의 단계와 주간 작업에 대응시킨다.

| 0.1.5 항목 | 충족 단계(작업) |
| --- | --- |
| LLVM 읽기·변경 경로 | S1(`w2`), S2(`w3`), S5(`w6`). `Id<T>??`는 S4(`w5`) |
| 혼합 모듈 경계와 정확한 횟수 | S0(`w1`), S5(`w6`·`w7`) |
| Optional·`Result`·레코드·튜플·enum·중첩 컨테이너 행렬 | S5(`w6`·`w7`) |
| PERF-5와 메모리 게이트 | S3(`w4`), S6(`w8`·`w9`) |
| 문서 반영 | S6(`w9`) |

- [x] P1~P4의 회귀 테스트가 통과한다.
- [x] T1~T22 × O1~O9 × 다섯 방식의 모든 칸에 판정이 있다.
- [x] 혼합 경계의 복제·해제·RC·COW 횟수가 예상과 같다.
- [x] Map 하강에 타입별 저장 분기와 이전 함수 호출이 없다.
- [ ] 엄격 할당 감사, ASAN, LSan 결과가 있다. 미실행이면 0.1.5 완료로 판정하지 않는다.
- [ ] 승인된 성능·메모리 기준으로 PERF-5를 판정했다.
- [ ] 명세, 설계, 지원표가 결과와 같다.

## 향후 확장성

| 확장 | 필요한 변경 |
| --- | --- |
| 새 복합 타입 | `ValueLayouts`와 `ReleaseClass`에 규칙 추가, 타입 표 한 줄. Map 코드는 그대로 |
| List, Pool, Closure | 같은 descriptor를 쓸 수 있다. 빠른 경로와 ABI가 다르므로 RFC-0025에서 정한다 |
| 순회와 동등 비교 | 기존 빌린 반복자와 `lookup_borrowed`를 쓴다. descriptor에 비교 callback을 넣지 않는다 |
| 새 백엔드, WASM | 계획을 읽고 callback을 함수 인덱스나 정적 분기로 구현한다 |
| 소유권 최적화 | MIR이 복제를 빌림으로 바꾼다. 런타임 계약은 그대로 |
| 정형 검증 | 상태 전이와 I1~I15가 모델의 입력이 된다. 지금은 속성 테스트로 확인한다 |

이 확장을 위해 미리 trait이나 flag를 추가하지 않는다.

## 위험과 미해결 질문

### 결정이 필요한 항목

| ID | 질문 | 제안 |
| --- | --- | --- |
| **D0** | P1·P2를 설계 승인 전에 hotfix로 고칠 것인가 | 고친다. 잘못된 결과를 조용히 내고, S0는 다른 단계와 독립이다 |
| **D1** | `MapValuePlan`을 RFC-0025 승인 전에 Map 전용으로 도입할 것인가 | 도입한다. RFC-0008 §4의 범위 안이며 나중에 공유할 수 있는 형태로 둔다 |
| **D2** | `Id<T>??`를 위해 태그 상자를 두 워드로 넓힐 근거를 무엇으로 할 것인가 | **승인됨(0.1.5-w5):** RFC-0025 §2 중 Optional과 `Result` 부분만 먼저 승인하고 구현했다(24바이트 상자, 기존 16바이트 상자 유지). 튜플·enum payload와 클로저는 후속 작업으로 둔다 |
| **D3** | 성능·메모리 허용 기준 | **승인됨(0.1.5-w8):** [허용 기준](#허용-기준) 표를 확정하고 [Windows PERF-5 측정 보고서](../../reports/benchmarks/0.1.5-w8-map-perf5-windows.md)에서 전 항목 통과를 확인했다(Linux 교차 검증은 `w9`·`w10` 이관) |
| **D4** | 엔트리 축소(S3)를 0.1.5에 넣을 것인가 | 넣는다. RFC-0008의 "엔트리마다 중복될 필요는 없다"를 충족하고 PERF-5 메모리 판정에 직접 영향을 준다 |
| **D5** | `(Id<T>, i64)`, `[{i64: str}]`, `[i64?]`의 `get`처럼 Map 밖에서도 막힌 타입의 0.1.5 처리 | 언어 전체의 제한으로 문서화하고 같은 `E4017`을 확인한다. Map만의 예외를 만들지 않는다 |

### 위험

| 위험 | 대응 |
| --- | --- |
| 저장 크기 변경이 이전 캐시 오브젝트와 섞인다 | S0에서 캐시 무효화를 테스트한다 |
| 40바이트 엔트리에서 `Drop` 책임이 흩어진다 | `OwnedSlot`과 `NativeMap` 두 곳으로 제한하고 실패 주입으로 확인한다 |
| S1이 지금 되는 타입을 거부한다 | 이전 판정과 새 판정을 타입 표 전체에서 비교한 뒤 이전 코드를 지운다 |
| 해제 중 callback이 다른 Map을 해제한다 | 지연 해제 안에서 중첩 Map을 해제하는 테스트를 먼저 추가한다 |
| `llvm`의 변경이 `develop`에 없다 | 구현은 두 브랜치를 합친 뒤 시작한다 |
| Windows와 LSan 환경이 준비되지 않는다 | 미실행으로 기록하고 0.1.5(`w9`·`w10`)를 완료로 판정하지 않는다 |

## Implementation Status

S0~S6-1(`0.1.5-w1`~`w8`, Windows PERF-5 포함)이 구현 및 검증되어 있으며 S6-2(`w9`~`w10`, Linux 교차 검증·ASAN/LSan·명세 동기화)가 남아 있다. 현재 Map의 구현 상태는 [범용 Map 값 저장](generic-map-value-storage.md#implementation-status)에 있다.

## Related Documents

[범용 Map 값 저장](generic-map-value-storage.md) · [RFC-0008](../../rfcs/0008-generic-map-value-storage.md) · [RFC-0025](../../rfcs/0025-unified-value-storage-and-release.md) · [Value Layout](value-layout.md) · [Copy-on-Write](copy-on-write.md) · [지연 해제](deferred-drop.md) · [값 표현](../codegen/value-representation.md) · [ABI 하강](../codegen/abi-lowering.md) · [백엔드 일치](../../quality/backend-parity.md) · [메모리 안전성](../../quality/memory-safety.md) · [기술 부채](../../roadmap/technical-debt.md)
