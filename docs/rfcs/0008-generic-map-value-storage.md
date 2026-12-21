# RFC-0008 — 범용 Map 값 저장과 복합 자료형의 소유권 관리

- **상태:** Accepted
- **작성일:** 2026-12-17
- **관련 구성 요소:** HIR Value Layout, MIR/Perceus, Cranelift JIT/AOT, MLIR/LLVM, WASM, avocet-rt, JSON 코덱
- **작업:** [LANG-7](../roadmap/milestone-0.1.md)

## Summary

맵의 값 `V`를 자료형별 `ValueKind` 열거에 의존하지 않고, 단형화된 타입의 공통 Memory Layout, Value Representation, 소유권 연산으로 저장한다. 기존 키 타입과 해시 테이블, MVS 의미론은 유지한다. `Option<str>`와 `Option<Item>`은 이 계약을 검증하는 두 사례이며 별도 저장 종류가 아니다. 장기적으로 합법적인 저장 가능 값 타입을 조합해도 맵만의 추가 제한이 없어야 한다.

이 설계 방향은 승인되었다. 정확한 native C ABI 서명과 등록 방식 등 구현 세부사항은 구현 전에 확정한다. 구현 및 검증이 끝나면 지원 범위 명세를 결과에 맞추어 갱신한다. 결정 근거는 [ADR-0018](../adr/0018-generic-map-value-storage.md), 현행 계약은 [범용 Map 값 저장 설계](../design/memory/generic-map-value-storage.md)에 둔다.

## Motivation

[`option_more_cases.avo`](../../tests/option_test/option_more_cases.avo)의 `map_opt_str`와 `map_opt_struct`는 다음 바인딩에서 `E4017`을 보고한다.

```avo
let m: {str: Option<str>} = {"a": Some("hi")}
let m: {str: Option<Item>} = {"a": Some(Item { id: 1, name: "a" })}
```

현재 구현에는 세 가지 독립적인 제약이 있다.

| 위치 | 제약 |
| --- | --- |
| [`jit_values.rs`](../../crates/avocet-codegen-cranelift/src/jit_values.rs), [`jit_ownership.rs`](../../crates/avocet-codegen-cranelift/src/jit_ownership.rs) | `value_kind(V)`가 없으면 맵 자체의 CFG 지원을 거부한다. 이는 타입 검사 오류가 아니다. |
| [`values.rs`](../../runtime/avocet-rt/src/values.rs) | `NativeMap`의 `Slot { word: u64, kind: ValueKind }`는 한 워드와 정해진 dup/drop 분기만 지원한다. 레코드·태그 값의 타입별 해제와 두 워드 비참조 값을 표현하지 못한다. |
| [`jit.rs`](../../crates/avocet-codegen-cranelift/src/jit.rs), [`llvm_lower.rs`](../../crates/avocet-codegen-mlir/src/llvm_lower.rs), [`core.rs`](../../runtime/avocet-rt/src/core.rs) | 맵 생성·삽입·조회 ABI가 한 워드 값에 고정되어 있다. 예를 들어 Cranelift 조회 결과 슬롯은 8바이트다. |

`Ty::Optional`을 `value_kind`에 추가하는 것만으로는 위의 저장 폭, 포인터 구분, 소유권, 조회 ABI가 해결되지 않는다. COR-5에서 트리 방출기를 제거했으므로 트리 경로로 우회하지 않는다.

## Proposed Design

### 범위와 공개 계약

- 기존 `{K: V}` 문법, 키 `i64`·`bool`·`str`의 동등성과 해싱, 중복 키의 마지막 값 보관, `m.len`, 없는 키의 인덱스 조회 트랩, 원소 대입의 CoW를 유지한다. [현행 명세](../spec/avocet-spec.ko.md)
- `V`는 구체화된 저장 가능 값이다. 스칼라와 유닛, 문자열, 리스트, 맵, 레코드, 튜플, enum, `Option`, `Result`, 함수 값, `Id<T>` 및 `Id<T>?`, 그리고 이들의 제네릭·중첩 조합을 같은 계약으로 처리한다. `Pool<T>`와 외부 핸들은 각 타입의 기존 소유권·저장 제약을 만족할 때만 허용한다. 빌린 참조, 스코프 한정 task/FFI 능력, 미구체화 타입 등 원래 저장할 수 없는 값을 허용하지 않는다.
- 키 타입 확대, 순회 순서, 공개 `get`/`remove`/`contains` API는 LANG-1의 별도 계약이다. 다만 이 기능들이 재사용할 내부 존재 여부·이동·해제 연산은 이 설계로 통일한다. JSON 지원 타입과 WIT 공개 ABI의 확대, 작은 `Option`/`Result`의 무할당 표현(PERF-2), 클로저 환경 전면 재작성은 별도 작업이다.

### 1. 타입별 값 저장 계약

타입 검사 및 제네릭 치환 후 HIR의 [`ValueLayouts`](../../crates/avocet-hir/src/value_layout.rs) 결과와 MIR의 소유권 연산 정보를 결합해 값 타입 하나를 위한 불변 공통 descriptor를 만든다. Memory Layout과 SSA/ABI 표현을 혼동하지 않는다. descriptor는 새 타입 분류표가 아니라 기존 타입 계약의 런타임용 구체화다. Map은 이 descriptor의 첫 소비자이며, descriptor 계약은 이후 List, Pool, Closure 등 저장소도 재사용할 수 있도록 Map과 독립적으로 정의한다. 이 RFC의 ABI와 구현 범위는 Map에 한정한다.

descriptor는 타입별 레이아웃과 값 연산을 기술한다. 각 슬롯의 초기화 여부와 소유권 상태는 MIR의 제어 흐름 및 런타임 저장소가 관리하며 descriptor에 넣지 않는다. HIR/MIR 내부 Rust 타입 객체를 런타임에 노출하지 않는다.

| 정보 | 역할 |
| --- | --- |
| `size`, `align` | 저장 슬롯에 실제로 필요한 크기와 정렬. 0바이트 유닛도 논리적으로 초기화된 값이다. |
| `representation` (컴파일러 측) | `Unit`, `Word`, `TwoWords`, `Indirect`와 메모리 간 변환. 좁은 정수 확장, 부동소수점 비트, 포인터와 두 워드 ID를 올바르게 전달한다. |
| `clone_into(dst, src)` | 초기화되지 않은 목적지에 독립적인 소유 값 하나를 만든다. 비참조 값은 복사하고, 소유 힙 값은 기존 typed dup/retain 계약을 적용한다. |
| `move_into(dst, src)` | 초기화되지 않은 목적지에 값을 옮기고 소스의 소유권을 무효화한다. retain/dup은 하지 않는다. |
| `drop_at(slot)` | 초기화된 값의 소유권 하나를 해제하고 슬롯을 논리적으로 미초기화 상태로 전환한다. 기존 타입별 scanner와 deferred drop을 사용한다. |

이 연산의 상태 전이 계약은 다음과 같다.

| 연산 | 실행 전 | 실행 후 |
| --- | --- | --- |
| `clone_into(dst, src)` | `src` 초기화, `dst` 미초기화; 두 슬롯이 겹치지 않음 | `src`와 `dst` 모두 초기화; 각각 소유권 하나 |
| `move_into(dst, src)` | `src` 초기화, `dst` 미초기화; 두 슬롯이 겹치지 않음 | `src` 미초기화, `dst` 초기화; 전체 소유권은 하나 |
| `drop_at(slot)` | `slot` 초기화 | `slot` 미초기화; 해당 소유권 없음 |

초기화 상태는 바이트 패턴으로 추론하지 않는다. 저장소가 별도 비트나 제어 흐름 불변식으로 상태를 추적한다. 연산은 유효한 값 바이트만 읽고 padding을 관찰하지 않는다. `move_into`는 유효한 바이트를 옮긴 뒤 소스를 논리적으로 미초기화 처리하며, 이후 소스에 `drop_at`이나 다른 소유 연산을 적용하지 않는다.

이름과 ABI 시그니처는 제안이다. native descriptor에는 필요한 레이아웃과 정적 수명의 C ABI 연산만 포함하고, 별도의 런타임 타입 이름 검색은 하지 않는다. 트리비얼 복사/해제는 callback이 없는 최적화로 표현할 수 있다.

`Option`의 niche 또는 태그, `Result`와 enum의 활성 variant, 레코드·튜플의 포인터 필드 관리는 새 맵 전용 로직이 아니라 각 타입의 기존 표현·scanner 계약에 위임한다. `none`이나 비활성 payload는 해제하지 않는다. 비참조 두 워드 ID를 포인터로 취급하지 않고, `Indirect` 값의 스택 주소가 맵에 탈출하기 전에 필요한 힙 승격을 수행한다. 재귀 타입 descriptor 생성은 단형화된 타입 ID로 중복 제거하고 재귀 참조를 재사용하여 무한 전개하지 않는다.

### 2. NativeMap의 값 저장

기존 `HashMap<Key, ...>`과 키 표현을 유지하고, 값 슬롯의 관리를 descriptor 기반으로 교체한다. 맵은 생성 시 `V`의 descriptor 하나를 보유한다. 모든 엔트리의 타입은 동일하며 그 타입 정보가 엔트리마다 중복될 필요는 없다.

초기 네이티브 구현은 현재 값 레이아웃을 수용하는 정렬된 인라인 슬롯을 사용한다(최대 16바이트, 8바이트 정렬). 이 크기는 초기 storage policy일 뿐, 런타임 ABI의 영구 슬롯 크기가 아니다. descriptor의 `size`·`align`으로 슬롯 정책을 선택하며, 향후 ZeroSized, Inline8, Inline16, Indirect 같은 크기·정렬 기반 특화를 추가할 수 있다. 이 선택은 타입 이름이나 의미 종류에 의존하지 않는다. 큰 값이나 더 큰 정렬이 필요한 값은 지원하는 간접 저장으로 처리하고, 해당 정책이 아직 구현되지 않은 경우 명시적으로 진단한다. 스칼라와 기존 한 워드 객체에는 값별 추가 힙 박싱을 하지 않는다. 기존 타입의 힙 표현을 그대로 보관하며 내부 구조체를 맵 안에 강제로 펼치지 않는다.

슬롯의 초기화 여부는 엔트리 존재 및 연산의 소유 상태로 관리한다. 슬롯 바이트의 0이나 null을 키 부재로 해석하지 않는다. 엔트리를 제거하거나 해시 테이블의 재배치로 이동할 때 이미 이동된 값을 Rust `Drop`과 타입별 `drop_at` 양쪽에서 해제하지 않도록 단일 소유자를 둔다. 값 저장 용량 및 할당 크기 계산은 오버플로를 검사하고 기존 할당 실패 계약을 따른다.

### 3. 런타임 ABI와 소유권

아래는 논리적 ABI다. 실제 심볼 이름과 레이아웃은 ADR에서 확정한다. 키 carrier는 기존 한 워드 계약을 유지하며, `V`는 정렬된 typed result/storage 주소를 통해 전달한다. caller의 SSA/함수 ABI 자체를 변경하지 않는다.

| 연산 | 계약 |
| --- | --- |
| `map_new(key_kind, descriptor)` | 빈 맵과 소유 참조 하나를 반환한다. |
| `map_insert_owned(map, key, src)` | 고유 맵을 변경하고 소유 키와 값 하나를 소비한다. 맵 자체의 소유권은 호출자에게 남는다. 문자열 키는 기존과 같이 내용으로 해시·비교하고 맵 키 저장소가 키 내용을 독립적으로 보관한다. 삽입 키의 소유 문자열은 새 키와 중복 키 모두에서 런타임이 정확히 한 번 해제한다. 중복 키면 기존에 저장된 동등 키를 유지하고 기존 값만 정확히 한 번 해제한 뒤 새 값을 저장한다. |
| `map_get_owned(map, borrowed_key, out) -> found` | 키와 맵은 빌린다. 존재하면 `out`에 독립 소유 값 하나를 초기화하고 true, 부재 시 미초기화 상태로 false를 반환한다. |
| `map_copy(map)` | 독립적인 엔트리 테이블과 각 값의 소유권 하나를 만든다. 내부 힙 값은 MVS 공유 규칙에 따라 retain하며 깊은 복사를 강제하지 않는다. |
| `map_cow(owned_map)` | 독점이면 원본을 반환, 공유 상태면 복사한 뒤 입력 참조 하나를 소비한다. |
| `map_drop(map)` | 마지막 소유 참조에서 모든 초기화된 엔트리를 typed drop하고 테이블을 해제한다. 깊은 중첩 해제는 기존 deferred drop 계약을 따른다. |

소유권 상태 전이는 다음 계약을 따른다.

| 상황 | 소유권 처리 |
| --- | --- |
| 호출 전 평가·검증 실패 | 입력 소유권이 caller에 남고 caller cleanup이 정리한다. |
| 소비형 함수 진입 | 그 함수의 소비 인자는 callee로 이전된다. 호출자는 이전한 입력을 다시 정리하지 않는다. |
| 복구 가능한 호출 내부 실패 | callee가 소비된 입력과 부분 초기화된 런타임 상태를 정리한 뒤 실패를 보고한다. 소비 여부를 caller에 되돌려 선택하게 하지 않는다. |
| 정상 반환 | 연산별 결과 계약에 따라 소유권을 반환하거나 입력을 소비한다. `map_insert_owned`는 키와 값을 소비하고 맵 소유권은 caller에게 유지한다. |
| 복구 불가능한 trap | 기존 런타임 종료 및 할당 감사 계약을 따른다. |

삽입 실패를 반환할 수 있는 ABI 경로에서는 실패 상태를 명시적으로 보고하되 소비 인자를 caller에 돌려주지 않는다. 부분 삽입이 일어나기 전에 실패하거나, 실패 시 callee가 변경분을 정리·롤백해 맵을 유효한 상태로 남긴다. 실패한 조회에서는 `out`을 읽거나 해제하지 않는다. 평가 도중 조기 반환·`?` 등 호출 전 실패에서만 MIR CFG cleanup이 아직 caller 소유인 입력을 정리한다.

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

- native descriptor의 정확한 C ABI, 모듈 등록과 세션 종료 순서, callback 재진입 및 deferred drop 연동, 구 ABI 제거 시점을 구현 전에 확정한다. 초기 수명 계약은 프로그램 또는 JIT 세션 전체 수명이며 동적 모듈 해제는 지원하지 않는다. callback을 쓸 수 없는 타깃은 WASM-1에서 대응한다.
- 16바이트 인라인 초기 정책의 캐시·메모리 비용을 기준선과 비교한다. 비용이 허용 기준을 넘으면 크기별 저장 특화나 별도 버퍼 배치 변경을 새 ADR로 결정한다.
- 컴파일러가 이미 일반 값으로 표현하는 모든 타입과 Map 저장 가능 타입의 차이를 조사한다. 기존 함수 ABI 등 별도 제약 때문에 값을 만들거나 사용할 수 없다면 선행 작업과 진단을 명시한다.
- 일정은 LANG-7의 0.1.4 범위를 보존하며, 0.1.2의 정수/WASM 수정 릴리스를 차단하지 않는다.

## Verification

아래 검증은 승인 후 구현의 완료 게이트다. 현재 통과를 주장하지 않는다.

| 계층 | 필수 검증 |
| --- | --- |
| 공통 계약 | 유닛(0바이트), 좁은 정수, 부동소수점, 단일 워드 힙 포인터, 다중 워드 ID의 크기·정렬·복사·이동·해제 및 제네릭 치환; 각 연산의 초기화 상태 전이; 지원 슬롯의 정렬·재배치 안전성; 초기 지원 범위를 벗어난 크기·정렬의 명시적 진단 |
| 값 조합 | 레코드·튜플·enum·`Option<T>`·`Result<T,E>`·중첩 리스트/맵·재귀 레코드·제네릭 인스턴스·함수 값·ID; `Some`/`none`, 활성/inactive payload, 빈 맵, 키 중복, 존재와 부재 |
| 소유권 | 생성·조회·삽입·교체·복사·고유/공유 COW, 조회 결과가 맵보다 오래 생존, 중첩 원소 변경 후 원본 불변, 스택 승격, 정상·조기 반환, 깊은 해제 및 강제 해시 테이블 재배치; 서로 다른 힙 객체인 동일 문자열 키 삽입 후 누수·이중 해제 없음; 삽입·복사 중 실패 주입 시 부분 초기화 정리와 맵 유효성; Map 자체를 이동한 뒤 저장 주소 독립성; LANG-1 삭제/이동 연산과 함께 검증 |
| 진단 | 기존 `option_more_cases.avo`의 두 E4017 제거와 `check`·`run`·`test`·`build` 일치. 미지원 타입·타깃은 동일 위치와 진단을 계속 보고한다. 기존 파일은 길이만 조회하므로 실제 값 조회·패턴 매칭·교체·복사를 별도 공식 회귀 픽스처로 추가한다. |
| 백엔드 | Cranelift JIT/Debug/Release와 실제 LLVM Release의 결과 비교, JIT 엄격 할당 감사, 네이티브 혼합 모듈 경계(생성·전달·해제), Windows/Linux, JSON 회귀. descriptor와 callback 코드가 JIT 세션 종료 전까지 유지되는지 검증하고, 동적 모듈 해제를 지원하지 않는 동안 저장된 Map이 모듈 해제 뒤에도 살아남는 경로가 차단되는지 확인한다. WASM-1에서 Wasmtime 일치 검증을 별도로 완료한다. |
| 메모리·성능 | `AVOCET_STRICT_ALLOC_AUDIT=1`에서 새 픽스처 및 기존 회귀 게이트 통과, ASAN의 잘못된 접근/이중 해제 검사. 같은 환경과 기준선에서 아래 워크로드별 시간·할당 수·메모리 사용량을 비교하고, 스칼라 값별 신규 힙 할당이 없어야 한다. 성능 허용 기준은 기준선 측정 후 승인한다. |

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

공식 회귀는 [`tests/ui/pass`](../../tests/ui/pass/)와 CLI e2e에 등록한다. 검증 명령은 `avocet check/run/test/build`의 새 픽스처, `cargo test --locked -p avocet-rt`, `cargo test --locked -p avocet-codegen-cranelift`, `cargo test --locked -p avocet-codegen-mlir`, 관련 CLI e2e 및 문서 검사(`python tools/check-docs.py`)를 포함한다. 실제 LLVM·ASAN·Wasmtime 환경이 없어 검증하지 못한 항목은 통과로 기록하지 않는다. 완료 근거는 [메모리 안전성](../quality/memory-safety.md), [백엔드 일치](../quality/backend-parity.md) 기준에 따라 기록하고 명세 EN/KR, 설계, 타깃 지원표를 동기화한다.
