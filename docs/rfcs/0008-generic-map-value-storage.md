# RFC-0008 — 범용 Map 값 저장과 복합 자료형의 소유권 관리

- **상태:** Accepted
- **작성일:** 2026-12-17
- **관련 구성 요소:** HIR Value Layout, MIR/Perceus, Cranelift JIT/AOT, MLIR/LLVM, WASM, avocet-rt, JSON 코덱
- **작업:** [LANG-7](../roadmap/milestone-0.1.md)

## Summary

맵의 값 `V`를 자료형별 `ValueKind` 열거에 의존하지 않고, 단형화된 타입의 공통 Memory Layout, Value Representation, 소유권 연산으로 저장한다. 이 descriptor는 Map 전용 타입 체계가 아니라 List, Pool, Closure 등 저장소도 재사용할 공통 값 계약이다. 기존 키 타입과 해시 테이블, MVS 의미론은 유지한다. `Option<str>`와 `Option<Item>`은 이 계약을 검증하는 두 사례이며 별도 저장 종류가 아니다. 장기적으로 합법적인 저장 가능 값 타입을 조합해도 Map만의 추가 제한이 없어야 한다.

이 설계와 아래의 v1 논리 ABI 및 소유권 계약은 승인되었다. 플랫폼별 호출 규약과 등록 코드는 이 계약을 만족하도록 구현한다. 구현 및 검증이 끝나면 지원 범위 명세를 결과에 맞추어 갱신한다. 결정 근거는 [ADR-0018](../adr/0018-generic-map-value-storage.md), 현행 계약은 [범용 Map 값 저장 설계](../design/memory/generic-map-value-storage.md)에 둔다.

## Motivation

[`option_more_cases.avo`](../../tests/option_test/option_more_cases.avo)의 `map_opt_str`와 `map_opt_struct`는 다음 바인딩에서 `E4017`을 보고한다.

```avo
let m: {str: Option<str>} = {"a": Some("hi")}
let m: {str: Option<Item>} = {"a": Some(Item { id: 1, name: "a" })}
```

현재 구현에는 세 가지 독립적인 제약이 있다.

| 위치 | 제약 |
| --- | --- |
| [`jit_values.rs`](../../crates/avocet-codegen-cranelift/src/support/values.rs), [`jit_ownership.rs`](../../crates/avocet-codegen-cranelift/src/support/ownership.rs) | `value_kind(V)`가 없으면 맵 자체의 CFG 지원을 거부한다. 이는 타입 검사 오류가 아니다. |
| [`values.rs`](../../runtime/avocet-rt/src/values.rs) | `NativeMap`의 `Slot { word: u64, kind: ValueKind }`는 한 워드와 정해진 dup/drop 분기만 지원한다. 레코드·태그 값의 타입별 해제와 두 워드 비참조 값을 표현하지 못한다. |
| [`jit.rs`](../../crates/avocet-codegen-cranelift/src/map_ops.rs), [`llvm_lower.rs`](../../crates/avocet-codegen-mlir/src/llvm_lower.rs), [`core.rs`](../../runtime/avocet-rt/src/core.rs) | 맵 생성·삽입·조회 ABI가 한 워드 값에 고정되어 있다. 예를 들어 Cranelift 조회 결과 슬롯은 8바이트다. |

`Ty::Optional`을 `value_kind`에 추가하는 것만으로는 위의 저장 폭, 포인터 구분, 소유권, 조회 ABI가 해결되지 않는다. COR-5에서 트리 방출기를 제거했으므로 트리 경로로 우회하지 않는다.

## Proposed Design

### 범위와 공개 계약

- 기존 `{K: V}` 문법, 키 `i64`·`bool`·`str`의 동등성과 해싱, 중복 키의 마지막 값 보관, `m.len`, 없는 키의 인덱스 조회 트랩, 원소 대입의 CoW를 유지한다. [현행 명세](../spec/avocet-spec.ko.md)
- `V`는 구체화된 저장 가능 값이다. 스칼라와 유닛, 문자열, 리스트, 맵, 레코드, 튜플, enum, `Option`, `Result`, 함수 값, `Id<T>` 및 `Id<T>?`, 그리고 이들의 제네릭·중첩 조합을 같은 계약으로 처리한다. `Pool<T>`와 외부 핸들은 각 타입의 기존 소유권·저장 제약을 만족할 때만 허용한다. 빌린 참조, 스코프 한정 task/FFI 능력, 미구체화 타입 등 원래 저장할 수 없는 값을 허용하지 않는다.
- 키 타입 확대, 순회 순서, 공개 `get`/`remove`/`contains` API는 LANG-1의 별도 계약이다. 다만 이 기능들이 재사용할 내부 존재 여부·이동·해제 연산은 이 설계로 통일한다. JSON 지원 타입과 WIT 공개 ABI의 확대, 작은 `Option`/`Result`의 무할당 표현(PERF-2), 클로저 환경 전면 재작성은 별도 작업이다.

### 1. 타입별 값 저장 계약

타입 검사와 단형화가 끝나면 HIR [`ValueLayouts`](../../crates/avocet-hir/src/value_layout.rs)의 바이트 레이아웃 및 표현과 MIR Perceus가 정한 복제·해제 연산을 결합해 타입별 불변 descriptor를 만든다. descriptor 생성은 `(concrete type, ABI version)`으로 캐시한다. 레이아웃과 SSA/함수 ABI 표현은 구별한다. descriptor는 타입 분류 enum이 아니라 기존 타입 계약을 런타임에서 실행할 수 있게 구체화한 것이다. Map이 첫 소비자이며, 계약 자체는 List, Pool, Closure 등 다른 저장소도 쓸 수 있게 중립적으로 정의한다. 이 RFC의 컨테이너 ABI 변경은 Map에 한정한다.

descriptor는 타입별 레이아웃과 값 연산을 기술한다. 각 슬롯의 초기화 여부와 소유권 상태는 MIR의 제어 흐름 및 런타임 저장소가 관리하며 descriptor에 넣지 않는다. HIR/MIR 내부 Rust 타입 객체를 런타임에 노출하지 않는다.

`ValueDescriptorV1`은 다음 논리적 C ABI 필드를 가진다. 구조체 포인터와 callback 코드는 Map보다 오래 살아야 한다.

```c
typedef int32_t AvocetCloneStatusV1;
typedef AvocetCloneStatusV1 (*AvocetCloneIntoV1)(
    void *dst, const void *src);
typedef void (*AvocetDropAtV1)(void *slot);

typedef struct AvocetValueDescriptorV1 {
    uint32_t abi_version; /* must be 1 */
    uint32_t flags;       /* reserved; must be 0 in v1 */
    size_t size;          /* bytes in the stored value representation */
    size_t align;         /* power-of-two alignment of that representation */
    AvocetCloneIntoV1 clone_into; /* NULL means bitwise clone is trivial */
    AvocetDropAtV1 drop_at;       /* NULL means drop is trivial */
} AvocetValueDescriptorV1;
```

| 항목 | 계약 |
| --- | --- |
| `size`, `align` | 슬롯에 보관하는 값 표현의 바이트 크기와 정렬이다. 간접 표현은 pointee 본문이 아니라 저장하는 포인터의 크기·정렬을 적는다. `size == 0`은 유효하며 정렬은 1이다. |
| `clone_into(dst, src)` | 두 주소는 descriptor 정렬을 만족하고 겹치지 않는다. 성공(0)은 독립 소유 값 하나를 `dst`에 초기화한다. 비영(非零) 상태는 실패이며 callback은 부분 복제한 자원을 정리하고 `dst`를 미초기화 상태로 남긴다. `src`는 어느 경우에도 바뀌지 않는다. |
| `clone_into == NULL` | 바이트 복사만으로 소유권이 복제되는 trivial 값에서만 허용한다. runtime은 `size`바이트를 복사한다. 크기 0이면 복사할 바이트가 없다. |
| `drop_at(slot)` | 초기화된 값의 소유권 하나를 해제한다. 반환 뒤 슬롯은 논리적으로 미초기화이며 다시 drop하면 안 된다. callback은 비지역 trap 외에는 실패 상태를 반환하지 않는다. |
| `drop_at == NULL` | 해제할 자원이나 참조 수가 없는 trivial 값에서만 허용한다. |

descriptor에는 포인터 여부나 타입 이름을 담지 않는다. callback이 각 구체 타입의 scanner/소유권 연산을 수행한다. ABI 버전·예약 플래그·정렬을 Map 생성 시 한 번 검증한다. 모르는 버전, 0이 아닌 예약 플래그, 유효하지 않은 정렬은 소유 인자를 받기 전에 거부한다.

`move_into(dst, src)`는 descriptor callback이 아니다. 두 주소가 정렬되고 겹치지 않으며 source가 초기화, destination이 미초기화인 상태에서 runtime이 `size`바이트를 옮긴다. 완료 시 destination이 초기화되고 source는 소유권 관점에서 미초기화된다. `size == 0`이면 바이트 동작은 없지만 상태 전이는 동일하다. 구현 언어의 raw copy 뒤에는 source를 drop하지 않는 소유 상태 전이가 반드시 적용된다.

연산의 상태 전이 계약은 다음과 같다.

| 연산 | 실행 전 | 실행 후 |
| --- | --- | --- |
| `clone_into(dst, src)` 성공 | `src` 초기화, `dst` 미초기화; 두 슬롯이 겹치지 않음 | `src`와 `dst` 모두 초기화; 각각 소유권 하나 |
| `clone_into(dst, src)` 실패 | `src` 초기화, `dst` 미초기화; 두 슬롯이 겹치지 않음 | `src` 초기화, `dst` 미초기화; callback이 부분 복제 자원을 정리 |
| `move_into(dst, src)` | `src` 초기화, `dst` 미초기화; 두 슬롯이 겹치지 않음 | `src` 미초기화, `dst` 초기화; 전체 소유권은 하나 |
| `drop_at(slot)` | `slot` 초기화 | `slot` 미초기화; 해당 소유권 없음 |

초기화 상태는 바이트 패턴으로 추론하지 않는다. 저장소가 별도 비트나 제어 흐름 불변식으로 상태를 추적한다. 연산은 유효한 값 바이트만 읽고 padding을 관찰하지 않는다. `move_into`는 유효한 바이트를 옮긴 뒤 소스를 논리적으로 미초기화 처리하며, 이후 소스에 `drop_at`이나 다른 소유 연산을 적용하지 않는다.

`ValueDescriptorV1`은 native에서 정적 저장소에 두거나 JIT 세션 소유 descriptor arena에 둔다. 타입명 검색이나 HIR의 Rust `Ty` 포인터를 런타임에 넘기지 않는다. WASM에서는 C 함수 포인터 대신 같은 필드 의미를 가진 테이블 인덱스와 정적 dispatch를 쓴다. 두 형태는 같은 상태 전이 계약을 지킨다.

`Option`의 niche 또는 태그, `Result`와 enum의 활성 variant, 레코드·튜플의 포인터 필드 관리는 새 맵 전용 로직이 아니라 각 타입의 기존 표현·scanner 계약에 위임한다. `none`이나 비활성 payload는 해제하지 않는다. 비참조 두 워드 ID를 포인터로 취급하지 않고, `Indirect` 값의 스택 주소가 맵에 탈출하기 전에 필요한 힙 승격을 수행한다. 재귀 타입 descriptor 생성은 단형화된 타입 ID로 중복 제거하고 재귀 참조를 재사용하여 무한 전개하지 않는다.

### 2. NativeMap의 값 저장

기존 `HashMap<Key, ...>`과 키 표현을 유지하고, 값 슬롯의 관리를 descriptor 기반으로 교체한다. 맵은 생성 시 `V`의 descriptor 하나를 보유한다. 모든 엔트리의 타입은 동일하며 그 타입 정보가 엔트리마다 중복될 필요는 없다.

Map의 엔트리 저장소는 `size`와 `align`만으로 다음 정책을 고른다. 분류는 컨테이너 내부 구현이며 descriptor ABI의 고정 슬롯 크기를 뜻하지 않는다.

| 저장 정책 | 선택 조건 | 엔트리별 payload |
| --- | --- | --- |
| `ZeroSized` | `size == 0` | 없음. 키 존재와 값 초기화는 Map 엔트리 상태로 표현한다. |
| `Inline8` | `1..=8`바이트, `align <= 8` | 8바이트 정렬 inline 바이트열 |
| `Inline16` | `9..=16`바이트, `align <= 8` | 8바이트 정렬 16바이트 inline 바이트열 |
| `Indirect` | `size > 16` 또는 `align > 8` | descriptor 정렬을 만족하는 별도 payload allocation |

`Indirect`는 descriptor size/align으로 allocate하고 해제 때 같은 정렬을 사용한다. Map 내부 slot은 주소와 초기화 상태를 소유하며, payload 이동 시 주소가 바뀌어도 언어 값은 내부 주소를 관찰할 수 없다. 스칼라 및 기존 한 워드 객체는 추가 payload allocation을 하지 않는다. 타입 의미에 따른 분기나 타입별 Map 구현은 두지 않는다.

슬롯의 초기화 여부는 엔트리 존재 및 연산의 소유 상태로 관리한다. 슬롯 바이트의 0이나 null을 키 부재로 해석하지 않는다. 엔트리를 제거하거나 해시 테이블의 재배치로 이동할 때 이미 이동된 값을 Rust `Drop`과 타입별 `drop_at` 양쪽에서 해제하지 않도록 단일 소유자를 둔다. 값 저장 용량 및 할당 크기 계산은 오버플로를 검사하고 기존 할당 실패 계약을 따른다.

### 3. 런타임 ABI와 소유권

Map ABI는 descriptor 버전과 함수 심볼 suffix로 버전 구분한다. 키 carrier는 현재 `i64`·`bool`·`str` 한 워드 표현을 유지하고, `key_kind`는 scalar/string 키 표현만 구분하는 키 전용 분류다. Map 값은 `ValueKind`로 분류하지 않으며 `V`를 descriptor 정렬의 typed storage 주소로 전달한다. Avocet 함수의 SSA/호출 ABI는 변경하지 않는다. 논리 서명은 다음과 같다.

```c
typedef int32_t AvocetMapStatusV1;
typedef struct AvocetMap AvocetMap;

AvocetMapStatusV1 avocet_map_new_v1(
    uint32_t key_kind, const AvocetValueDescriptorV1 *value_desc,
    AvocetMap **out_map);
AvocetMapStatusV1 avocet_map_insert_owned_v1(
    AvocetMap *map, uint64_t owned_key, void *owned_value);
AvocetMapStatusV1 avocet_map_get_owned_v1(
    const AvocetMap *map, uint64_t borrowed_key,
    void *out_value, uint8_t *out_found);
AvocetMapStatusV1 avocet_map_copy_v1(
    const AvocetMap *map, AvocetMap **out_copy);
AvocetMapStatusV1 avocet_map_cow_owned_v1(
    AvocetMap *owned_map, AvocetMap **out_map);
void avocet_map_drop_v1(AvocetMap *map);
```

All status functions use zero for success and nonzero for a recoverable runtime error. Output pointers are initialized only on success. Missing key is a successful lookup with `out_found == 0`; `out_value` remains uninitialized. The compiler emits the language-level index trap after that result when lowering `m[key]`.

| 연산 | 계약 |
| --- | --- |
| `map_new(key_kind, descriptor)` | 빈 맵과 소유 참조 하나를 반환한다. |
| `map_insert_owned(map, key, src)` | 고유 맵을 변경하고 소유 키와 값 하나를 소비한다. 맵 자체의 소유권은 호출자에게 남는다. 문자열 키는 기존과 같이 내용으로 해시·비교하고 맵 키 저장소가 키 내용을 독립적으로 보관한다. 삽입 키의 소유 문자열은 새 키와 중복 키 모두에서 런타임이 정확히 한 번 해제한다. 중복 키면 기존에 저장된 동등 키를 유지하고 기존 값만 정확히 한 번 해제한 뒤 새 값을 저장한다. |
| `map_get_owned(map, borrowed_key, out) -> found` | 키와 맵은 빌린다. 존재하면 `out`에 독립 소유 값 하나를 초기화하고 true, 부재 시 미초기화 상태로 false를 반환한다. |
| `map_copy(map)` | 독립적인 엔트리 테이블과 각 값의 소유권 하나를 만든다. 내부 힙 값은 MVS 공유 규칙에 따라 retain하며 깊은 복사를 강제하지 않는다. |
| `map_cow(owned_map)` | 독점이면 원본을 반환, 공유 상태면 복사한 뒤 입력 참조 하나를 소비한다. |
| `map_drop(map)` | 마지막 소유 참조에서 모든 초기화된 엔트리를 typed drop하고 테이블을 해제한다. 깊은 중첩 해제는 기존 deferred drop 계약을 따른다. |

위 표의 논리 연산은 `*_v1` 함수로 연결된다. `map_new`와 `map_copy`는 out 포인터를 성공 시에만 초기화한다. `map_get_owned`는 부재를 상태 오류로 보지 않는다. ABI mismatch, null out 포인터 또는 Map/descriptor 타입 불일치는 소유권 이전 전 preflight 실패다. 유효한 소비 호출에 진입하면 소유 인자는 callee가 맡는다.

소유권 상태 전이는 다음 계약을 따른다.

| 상황 | 소유권 처리 |
| --- | --- |
| 호출 전 평가·검증 실패 | 입력 소유권이 caller에 남고 caller cleanup이 정리한다. |
| 소비형 함수 진입 | 그 함수의 소비 인자는 callee로 이전된다. 호출자는 이전한 입력을 다시 정리하지 않는다. |
| 복구 가능한 호출 내부 실패 | callee가 소비된 입력과 부분 초기화된 런타임 상태를 정리한 뒤 실패를 보고한다. 소비 여부를 caller에 되돌려 선택하게 하지 않는다. |
| 정상 반환 | 연산별 결과 계약에 따라 소유권을 반환하거나 입력을 소비한다. `map_insert_owned`는 키와 값을 소비하고 맵 소유권은 caller에게 유지한다. |
| 복구 불가능한 trap | 기존 런타임 종료 및 할당 감사 계약을 따른다. |

소유 Map을 소비하는 런타임 연산은 실패 상태를 명시적으로 보고하고 소비 입력을 caller에 돌려주지 않는다. `map_insert_owned`는 Map 자체는 소비하지 않으며, 실패 시 소유 키와 값을 callee가 drop하고 Map은 이전 상태로 남긴다. 이를 위해 key/value 준비와 allocation reserve를 commit 전에 끝내고, commit 뒤에는 fallible 작업을 두지 않는다. `map_get_owned`와 `map_copy`는 실패 시 부분 초기화 output/copy를 callee가 정리하고 빌린 입력은 유지한다. `map_cow_owned`는 실패 시 입력 Map과 부분 복사본을 callee가 정리하고 out을 미초기화로 둔다. trap은 복구 가능한 상태 오류와 구분하며 기존 runtime 종료 계약을 따른다.

조회는 키 부재와 값이 `none`인 경우를 분리한다. 예를 들어 `{str: Option<str>}`에서 존재하는 키의 `none`은 성공한 조회이며, 없는 키는 기존 인덱스 조회 트랩이다. 향후 LANG-1의 안전한 조회가 `Option<V>`를 반환하면 외부 부재와 내부 `none`을 구분해야 한다.

### 4. CFG·백엔드 통합

1. **HIR/MIR:** Map의 값 저장 가능 여부를 공통 레이아웃·소유권 descriptor 생성 가능 여부로 판정한다. 제네릭 치환, `needs_rc`, 삽입의 소비, 조회의 소유 결과, COW와 escaping 값의 승격을 검증한다. 별도 `Option<str>`/`Option<Item>` 분기를 추가하지 않는다. 미구현 연산은 기존 `E4017`로 조기 진단한다.
2. **Cranelift:** JIT/AOT의 생성·조회·대입·복사·해제를 같은 typed ABI로 낮춘다. 조회/삽입 임시 저장소의 크기와 정렬은 descriptor에서 얻고 실제 SSA 표현으로 pack/unpack한다. 기존 레코드/enum/optional scanner를 재사용한다.
3. **LLVM:** MLIR의 map 연산과 LLVM lowering이 같은 descriptor/런타임 ABI를 사용하도록 변경한다. Cranelift와 LLVM 함수가 서로 만든 맵을 받아 동일한 참조·해제 규칙으로 다룬다. PERF-5의 읽기 하강 결과를 보존·확장하고, Release의 자동 전환에 가려진 미구현은 실제 LLVM 함수 선택 증거로 구분한다.
4. **WASM:** 네이티브 callback 주소를 그대로 쓰지 않는다. 동일한 추상 연산을 선형 메모리의 레이아웃과 타깃의 타입별 함수 인덱스 또는 정적 dispatch로 실현한다. 현행 WASM 맵 지원 확대는 WASM-1 범위이므로 LANG-7에서는 지원하지 않는 조합을 정확히 진단하고, WASM-1에서 타깃이 지원하는 값 조합의 연산·소유권 일치를 검증한다. WIT 표현은 독립이다.

descriptor와 typed 함수는 맵보다 오래 살아야 한다. 초기 구현은 프로그램 또는 JIT 세션 전체 수명 동안 descriptor와 연결된 코드를 유지하고, 그 전에 모듈을 해제하지 않는다. 따라서 맵이 살아 있는 동안 callback 주소와 레이아웃 해석 코드가 유효하다. 동적 모듈 해제는 후속으로 모듈 참조 카운팅 등 명시적 수명 관리가 도입된 뒤에만 허용한다. AOT/LLVM 혼합 링크, 패키지 인스턴스의 동일 타입 및 캐시 재사용 시 함수 주소가 유효하고 같은 레이아웃을 해석하는지 검증한다. 런타임이 HIR이나 백엔드의 내부 Rust `Ty` 객체에 의존하지 않게 한다.

### 5. ABI 이관 및 JSON

기존 `avocet_map_new/insert/get/copy/drop`와 심볼 목록, JIT 함수 등록, LLVM 선언, 런타임 및 생성 코드 캐시를 함께 검토한다. 구 ABI와 신 ABI가 같은 심볼로 서로 다른 인자를 해석하지 않도록 버전이 구분된 심볼로 이관하고, 기존 호출자를 모두 새 계약 또는 동일 구현을 호출하는 호환 어댑터로 전환한 뒤 구 경로를 제거한다. 혼합된 이전 오브젝트는 무효화하거나 명시적으로 거부한다. 두 종류의 맵 힙 구조를 영구적으로 유지하지 않는다.

[`json.rs`](../../runtime/avocet-rt/src/json.rs)의 `ValueKind` 기반 생성과 `string_map_entries`의 빌린 `u64` 조회도 ABI 호출자다. 기존 JSON 지원 타입은 동일한 typed 저장·빌림 계약으로 이관하고 정렬된 키 순서 등 현재 코덱 의미론을 보존한다. 읽는 동안 맵이 살아 있어야 하고 빌린 슬롯이나 값 주소가 재배치·해제 이후 사용되어서는 안 된다. 복합 맵 저장 가능 여부가 JSON 직렬화 가능 여부를 암묵적으로 확대하지 않는다. 클로저 슬롯에 사용되는 `ValueKind`는 독립적으로 유지할 수 있으며, 맵 지원을 위해 그 enum을 확장하지 않는다.

## Compatibility

기존 문법, 키 규칙, 값 의미론, 오류 동작과 함수 ABI를 보존한다. 내부 Map 런타임 ABI 변경은 새 빌드의 컴파일러·런타임을 함께 사용해야 하는 변경이다. 별도의 공개 FFI 호환성을 주장하지 않는다. 소스가 저장 가능한 복합 값을 사용하면 새 지원 범위에서 `E4017`이 없어지지만, 타깃 미지원·스코프 제한은 기존 진단 계약을 유지한다.

LANG-1의 맵 조작 기능과 PERF-5의 LLVM 읽기를 재작성하지 않고 공통 ABI의 호출자로 이관한다. 새 저장 방식이 도입되는 동안 기존 스칼라/문자열 맵, 함수 값 맵 및 JSON 테스트를 계속 통과시킨다.

## Alternatives

| 대안 | 판단 |
| --- | --- |
| `OptionalString`, `OptionalRecord` 등을 `ValueKind`에 추가 | 중첩 조합마다 구현이 늘고 다중 워드 저장과 정확한 해제 문제를 해결하지 못한다. 제외한다. |
| 모든 값을 별도 힙 박스로 감싸고 Map 슬롯을 포인터 한 워드로 유지 | 구현은 단순하지만 스칼라 삽입마다 추가 할당·간접 접근이 발생한다. 기본 정책으로 채택하지 않는다. |
| 타입별 HashMap 구현 전체를 컴파일러가 단형화 | 성능 특화 가능성이 있으나 런타임·백엔드 중복 및 코드 크기 비용이 크다. 측정으로 필요성이 확인될 때 최적화 후보로 남긴다. |
| 공통 레이아웃과 typed clone/drop 기반 저장 | 기존 타입 메모리 의미론을 재사용하고 조합을 일반화하며 값별 박싱을 피할 수 있다. 제안 방식이다. 단, 내부 ABI 이관과 descriptor 수명 검증이 필수다. |

## Implementation Decisions

아래 세부사항은 승인된 공통 계약을 바꾸지 않는 구현 결정이다. 런타임 ABI 구현 전에 결정 문서와 설계에 기록한다.

- callback 재진입, deferred drop 중 같은 descriptor 재호출, allocator 실패 주입과 ABI-version migration을 구현 전 설계에서 검증한다. descriptor/code의 초기 수명은 프로그램 또는 JIT 세션 전체이며 동적 모듈 해제는 지원하지 않는다. WASM은 인덱스 기반 dispatch를 쓴다.
- `Inline16`과 `Indirect`의 비용을 기존 Map 기준선과 비교한다. 허용 기준 미달이면 저장 정책을 바꾸는 새 ADR을 작성한다.
- 컴파일러가 이미 일반 값으로 표현하는 모든 타입과 Map 저장 가능 타입의 차이를 조사한다. 기존 함수 ABI 등 별도 제약 때문에 값을 만들거나 사용할 수 없다면 선행 작업과 진단을 명시한다.
- LANG-7의 공통 값 계약과 런타임·Cranelift 기반은 0.1.4에서, 공통 Map 구현과 LLVM 통합은 0.1.5에서 진행한다. 이 일정은 0.1.2의 정수/WASM 수정 릴리스를 차단하지 않는다.

## Verification

아래 검증은 승인 후 구현의 완료 게이트다. `0.1.5-w1`~`w10`에서 Linux·Windows 구현 및 통합 검증을 완료했으며 최종 근거는 [v0.1.5 릴리스 게이트](../reports/release-validation/v0.1.5-release-gate.md)에 기록한다.

| 계층 | 필수 검증 | 0.1.5-w10 검증 상태 및 근거 |
| --- | --- | --- |
| 공통 계약 | 유닛(0바이트), 좁은 정수, 부동소수점, 단일 워드 힙 포인터, 다중 워드 ID의 크기·정렬·복사·이동·해제 및 제네릭 치환; 각 연산의 초기화 상태 전이; 지원 슬롯의 정렬·재배치 안전성; 초기 지원 범위를 벗어난 크기·정렬의 명시적 진단 | **통과 (Linux/Windows):** [`values.rs`](../../runtime/avocet-rt/src/values.rs) (0B~32B/16B 정렬 슬롯 오염·canary, preflight 거부), [`rt_map_storage_tests.rs`](../../runtime/avocet-rt/tests/rt_map_storage_tests.rs) (33개 레이아웃 256케이스 `proptest`), [`map_value_plan_tests.rs`](../../crates/avocet-mir/tests/map_value_plan_tests.rs) (256케이스 깊이 3 합성 타입 `proptest`) |
| 값 조합 | 레코드·튜플·enum·`Option<T>`·`Result<T,E>`·중첩 리스트/맵·재귀 레코드·제네릭 인스턴스·함수 값·ID; `Some`/`none`, 활성/inactive payload, 빈 맵, 키 중복, 존재와 부재 | **통과 (Linux/Windows):** [`collections_map_matrix_e2e.rs`](../../crates/avocet-cli/tests/collections_map_matrix_e2e.rs) (`T1`~`T22` 26개 구체 타입 × `O1`~`O9` × 5실행 방식, `T23` Indirect 런타임 전용), [`llvm_pools_and_maps_e2e.rs`](../../crates/avocet-cli/tests/llvm_pools_and_maps_e2e.rs) (`Id<T>??` 3상태 구분·`Result<Id<T>, E>` 24B 태그 상자 포함) |
| 소유권 | 생성·조회·삽입·교체·복사·고유/공유 COW, 조회 결과가 맵보다 오래 생존, 중첩 원소 변경 후 원본 불변, 스택 승격, 정상·조기 반환, 깊은 해제 및 강제 해시 테이블 재배치; 서로 다른 힙 객체인 동일 문자열 키 삽입 후 누수·이중 해제 없음; 삽입·복사 중 실패 주입 시 부분 초기화 정리와 맵 유효성; Map 자체를 이동한 뒤 저장 주소 독립성; LANG-1 삭제/이동 연산과 함께 검증 | **통과 (Linux/Windows):** [`collections_map_ownership_e2e.rs`](../../crates/avocet-cli/tests/collections_map_ownership_e2e.rs) (`--features map-counters`, `B1`~`B7`·`Rec`·`i64`·3-패키지 혼합 워크스페이스 정확한 clone/drop/raw-move/COW 카운터 및 무작위 연산열 차등 `proptest`), [`rt_map_storage_tests.rs`](../../runtime/avocet-rt/tests/rt_map_storage_tests.rs) (실제 `GlobalAlloc` OOM 실패 주입), [`values.rs`](../../runtime/avocet-rt/src/values.rs) (부분 clone 실패·deferred drop 재진입) |
| 진단 | 기존 `option_more_cases.avo`의 두 E4017 제거와 `check`·`run`·`test`·`build` 일치. 미지원 타입·타깃은 동일 위치와 진단을 계속 보고한다. 기존 파일은 길이만 조회하므로 실제 값 조회·패턴 매칭·교체·복사를 별도 공식 회귀 픽스처로 추가한다. | **통과 (Linux/Windows):** [`option_more_cases.avo`](../../tests/option_test/option_more_cases.avo)의 `check`·`run`·Debug·LLVM Release(`13/13`) `3, 12, 2, 2, 2, 4` 일치([`collections_map_matrix_e2e.rs`](../../crates/avocet-cli/tests/collections_map_matrix_e2e.rs)), 승인된 미지원 타입(`Wrap(Id<i64>)`, `[{i64: str}]`, `fn(u64) -> ()`) `E4017` 3명령 일치 및 `wasm32-wasip2` span `E4017` 고정 |
| 백엔드 | Cranelift JIT/Debug/Release와 실제 LLVM Release의 결과 비교, JIT 엄격 할당 감사, 네이티브 혼합 모듈 경계(생성·전달·해제), Windows/Linux, JSON 회귀. descriptor와 callback 코드가 JIT 세션 종료 전까지 유지되는지 검증하고, 동적 모듈 해제를 지원하지 않는 동안 저장된 Map이 모듈 해제 뒤에도 살아남는 경로가 차단되는지 확인한다. WASM-1에서 Wasmtime 일치 검증을 별도로 완료한다. | **통과 (Linux/Windows):** 32개 구체 타입 Cranelift↔LLVM descriptor 일치, 실제 LLVM v1 IR·레거시 심볼 부재, 함수·4-패키지 혼합 워크스페이스 양방향 경계, JSON(`stdlib_json_e2e`, `map_narrow_json.avo`), 영구 오브젝트 캐시 무효화 및 Windows 전체 워크스페이스(911/911)·배포 아카이브 스모크 통과([v0.1.5 릴리스 게이트](../reports/release-validation/v0.1.5-release-gate.md)). WASM-1은 `0.1.7`로 분리 |
| 메모리·성능 | `AVOCET_STRICT_ALLOC_AUDIT=1`에서 새 픽스처 및 기존 회귀 게이트 통과, ASAN의 잘못된 접근/이중 해제 검사. 같은 환경과 기준선에서 아래 워크로드별 시간·할당 수·메모리 사용량을 비교하고, 스칼라 값별 신규 힙 할당이 없어야 한다. 성능 허용 기준은 기준선 측정 후 승인한다. | **통과 (Linux/Windows):** [Linux 메모리 안전성 감사](../reports/memory-audits/0.1.5-w9-map-memory-safety.md) (엄격 할당 감사, Nightly ASAN+LSan `detect_leaks=1` 188/188, LLVM `sanitize_address` ASAN+LSan 9/9, Cranelift canary 12/12, 혼합 5/5 — 오류·누수 0건), [Windows 최종 엄격 할당 감사·canary 및 v0.1.3 비교](../reports/release-validation/v0.1.5-release-gate.md) (`map_int` −29.0%/−28.0%, `map_str` −17.6%/−14.7%), [Windows PERF-5](../reports/benchmarks/0.1.5-w8-map-perf5-windows.md) 및 [Linux PERF-5](../reports/benchmarks/0.1.5-w9-map-perf5-linux.md) D3 기준 전 항목 통과(1M `i64` 35.65 B/entry, 스칼라/`Id`/문자열 조회 할당 0회) |

성능 측정은 다음 워크로드를 분리한다.

| 벤치마크 | 측정 대상 |
| --- | --- |
| `map_scalar_insert` | 스칼라 삽입 성능 |
| `map_scalar_lookup` | 스칼라 조회 성능 |
| `map_string_lookup` | 문자열 키·값 조회 |
| `map_record_insert` | 복합 값 저장 비용 |
| `map_optional_lookup` | 태그·niche 처리 |
| `map_cow_clone` | 공유 Map의 변경 비용 |
| `map_nested_drop` | 중첩 자료형 해제 비용 |
| `map_memory_usage` | 슬롯 크기와 할당 비용 |

무작위 삽입·조회·삭제 시퀀스는 참조 Map 모델과 결과를 비교한다. 단위 값의 삽입·조회·삭제는 0바이트 값과 키 존재 여부를 구분하는지 검증한다. 큰 정렬 요구 타입은 인라인 경계를 넘는 경로의 안전성 또는 미지원 진단을 확인한다.

공식 회귀는 [`tests/ui/pass`](../../tests/ui/pass/)와 CLI e2e에 등록한다. 검증 명령은 `avocet check/run/test/build`의 새 픽스처, `cargo test --locked -p avocet-rt`, `cargo test --locked -p avocet-codegen-cranelift`, `cargo test --locked -p avocet-codegen-mlir`, 관련 CLI e2e, `python3 tools/verify-map-asan.py` 및 문서 검사(`python tools/check-docs.py`)를 포함한다. 실제 LLVM·ASAN·Wasmtime 환경이 없어 검증하지 못한 항목은 통과로 기록하지 않는다. 완료 근거는 [메모리 안전성](../quality/memory-safety.md), [백엔드 일치](../quality/backend-parity.md) 기준에 따라 기록하고 명세 EN/KR, 설계, 타깃 지원표를 동기화한다.
