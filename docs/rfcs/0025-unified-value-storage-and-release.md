# RFC-0025: 네이티브 값의 저장과 해제 분류 단일화

- **상태:** Accepted
- **작성일:** 2026-12-23
- **승인일:** 2026-12-24
- **관련 구성 요소:** `avocet-hir`, `avocet-mir`, `avocet-codegen-cranelift`, `avocet-codegen-mlir`, `avocet-rt`
- **관련 문서:** [ADR-0025](../adr/0025-unified-value-storage-and-release.md), [ReleasePlan 설계](../design/memory/release-plan.md), [ReleasePlan 아키텍처](../architecture/release-plan.md), [Hotfix 조사 결과](../hotfix/completed/2026-12-22-native-builtin-optional-support.md), [Perceus 설계](../design/memory/perceus.md), [값 표현](../design/codegen/value-representation.md), [RFC-0008](0008-generic-map-value-storage.md)

## Summary

타입마다 "어떻게 저장하고 해제하는가"를 한 번만 도출한다. 그 결과를 해제 계획(`ReleasePlan`)이라 부르고 옵션, `Result`, 튜플, 레코드, enum, 리스트, 맵, 풀, 클로저가 함께 쓴다. 계획을 만들 수 없는 타입은 이유와 함께 `E4017`로 거부한다. 해제 방법을 모르는 값을 "해제할 것이 없는 값"으로 처리하지 않는다.

런타임에서는 풀의 해제 정보와 클로저의 캡처 슬롯을 RFC-0008의 `ValueDescriptorV1`로 바꾼다. 리스트의 런타임 ABI는 바꾸지 않는다.

## Motivation

Cranelift는 값이 놓이는 위치마다 다른 함수로 타입을 분류한다. 모두 "이 값을 이 위치에 저장하고 해제할 수 있는가"를 묻지만 답이 서로 다르다.

| 위치 | 분류 지점 | `v0.1.5` 이후 잔여 상태 |
| --- | --- | --- |
| 옵션, `Result`, enum의 payload | `payload_kind`, `leaf_payload` | **완료 (`0.1.6-w3`, 분류 제거)** |
| 튜플 원소, 리스트 필드 | `native_tuple`, `list_field` | **완료 (`0.1.6-w3`, 분류 제거)** |
| 맵 값 | `map_value_supported` 등 | **완료 (`0.1.5-w2`~`w3`, `MapValuePlan` 단일화)** |
| 클로저 캡처 | `value_kind`, `drop_symbol` | **완료 (`0.1.6-w5`, 분류 제거)** |
| 풀 원소 | `jit.rs`의 `pool_layouts`, `pool_enum_layouts` | **완료 (`0.1.6-w4`, 분류 제거)** |

그 결과로 다음 문제가 있다. 2026-12-23에 `hotfix` 브랜치에서 확인했으며, `0.1.5`에서 Map과 24바이트 `Optional`/`Result` 상자 부분은 먼저 해소되었다.

| 문제 | 예 | `v0.1.5` 이후 상태 |
| --- | --- | --- |
| 한 워드 값이 일부 위치에서만 거부된다. | `(1, time.ms(3))`과 enum payload `u8?`은 `E4017`이다. `Duration?` 레코드 필드도 같은 이유로 0.1.2에서 `E4017`이 되었다. | Map 값은 `0.1.5-w2` 완료; 튜플·enum·풀 잔여 (`0.1.6-w3`) |
| 제네릭 레코드의 옵션을 필드에 둘 수 없다. | `struct H { g: Gen<i64>? }` | Map 값은 `0.1.5-w2` 완료; 레코드 필드·enum 잔여 (`0.1.6-w3`) |
| 두 워드 값을 상자에 담을 수 없다. | `Result<Id<T>, E>`, 튜플 원소 `Id<T>?` | `Optional`·`Result` 24B 상자는 `0.1.5-w5`, 튜플·enum·클로저는 `0.1.6-w5` 완료 |
| 분류에서 빠진 타입이 조용히 누수된다. | `Pool<Msg>`(`Msg`는 enum)는 원소를 해제하지 않았다. `pool_layouts`의 마지막 분기가 "해제 없음"이었기 때문이다. 0.1.4에서 풀에 크기 함수를 넘겨 먼저 고쳤다([풀 설계](../design/memory/pool-and-handle.md)). | `0.1.6-w4`에서 descriptor로 통합 완료 |
| `check`를 통과한 뒤 코드 생성이 실패한다. | `Pool<Id<i64>>`는 Cranelift 검증 오류로 끝난다. 풀 슬롯은 한 워드이고 `Id<T>`는 두 워드다. | `0.1.4` Hotfix로 `E4017` 진단 전환 완료; `0.1.6-w4`에서 지원 완료 |

LLVM은 [`release_kind`](../../crates/avocet-codegen-mlir/src/lower.rs) 하나로 재귀적으로 분류한다. 이 제안은 그 방식을 두 백엔드의 공통 계약으로 옮긴다.

0.1.4의 Hotfix는 상자를 세는 규칙(`needs_rc`, `is_niche_optional`)을 HIR의 한 정의로 모았다. 분류와 런타임 ABI는 그대로 남아 있다.

## Proposed Design

### 1. 해제 계획

구체화된 타입 하나의 계획을 `ValueLayouts`, `needs_rc`, `is_niche_optional`, enum 정의에서 도출한다. `0.1.5-w2`에서 [`avocet-mir/src/map_value.rs`](../../crates/avocet-mir/src/map_value.rs)에 도입한 `MapValuePlan`(`ReleaseId`·`ReleaseNode`·`ReleaseClass` 유한 그래프, [DESIGN-MEM-009](../design/memory/generic-map-value-storage.md))을 별도로 중복 구현하지 않고 `avocet-mir`의 위치 중립 `ReleasePlan`으로 승격해 `(구체 타입)`으로 캐시한다. `MapValuePlan`은 그 위의 Map 전용 뷰/별칭으로 유지하며, 값이 놓일 위치는 입력이 아니다.

| 계획 | 해당 타입 | 해제 |
| --- | --- | --- |
| `None` | `needs_rc`가 거짓인 타입 | 없음 |
| `Runtime(f)` | `str`, 맵, 풀, 함수 값, Python 핸들 | 런타임 함수 `f` 호출 |
| `Box` | 상자가 있는 옵션, `Result`, 튜플, 레코드, enum | 참조 수를 줄이고, 마지막이면 자식을 해제한 뒤 상자를 해제 |
| `List(계획)` | 리스트 | 원소 계획에 맞는 기존 리스트 해제 함수 |

`Box`는 variant마다 크기와 `(오프셋, 자식 계획)` 목록을 갖는다. 튜플과 레코드는 variant가 하나다. 재귀 타입의 자식은 계획의 번호로 가리킨다. 옵션 레코드의 반복 해제처럼 재귀를 피하는 최적화는 같은 계획에서 고른다.

다음 불변식을 둔다.

1. 도출에 성공한 타입에서는 계획이 `None`인 것과 `needs_rc`가 거짓인 것이 같다.
2. 같은 타입은 어느 위치에서도 같은 계획을 쓴다.
3. 도출은 계획 또는 거부 이유를 반환한다. 백엔드는 이유를 버리거나 `None`으로 바꾸지 않는다.
4. `check`와 코드 생성은 같은 도출 결과를 쓴다.
5. 복제는 상자의 참조 수만 늘린다. 자식의 복제와 해제는 상자가 새로 만들어지거나 없어질 때 한 번씩 일어난다.

위치가 추가로 정하는 것은 슬롯 너비뿐이다. 너비는 `ValueLayouts`의 크기와 정렬에서 얻는다.

### 2. 두 워드 payload

> **구현 상태:** 옵션과 `Result`의 24바이트 상자는 `0.1.5-w5`(D2), 튜플·enum·클로저의 두 워드 값은 `0.1.6-w5`에서 구현했다.

상자의 payload 오프셋을 "번호 × 8"이 아니라 앞 payload 크기의 누적으로 계산한다.

- 옵션과 `Result`의 상자는 태그 한 워드와 payload 영역으로 이루어진다. 영역의 크기는 가장 큰 variant에 맞춘다. 한 워드 payload의 상자는 지금처럼 16바이트이고 `Result<Id<T>, E>`는 24바이트다. 상자 크기가 타입마다 하나이므로 해제할 때 태그를 읽어 크기를 정할 필요가 없다.
- enum 상자는 지금처럼 variant마다 크기가 다르다.
- `Id<T>?`는 상자가 없는 두 워드 표현을 유지한다. 튜플과 enum payload에서는 두 워드를 차지한다.

옵션과 `Result`의 상자를 없애는 표현은 이 RFC의 범위가 아니다(PERF-2). 그 작업은 `Box`를 다른 계획으로 바꾸는 것으로 표현할 수 있다.

### 3. 런타임 ABI

RFC-0008은 `ValueDescriptorV1`(크기, 정렬, `clone_into`, `drop_at`)을 다른 저장소도 쓸 수 있게 정의하고 ABI 변경은 맵에 한정했다. 저장소별로 다음과 같이 적용한다.

| 저장소 | 지금 | 제안 |
| --- | --- | --- |
| 맵 | `ValueDescriptorV1` + `MapValuePlan` (`0.1.5` 완료, [DESIGN-MEM-009](../design/memory/generic-map-value-storage.md)) | 유지. `MapValuePlan`을 공통 `ReleasePlan`의 Map 뷰로 연결 |
| 풀 | `avocet_arena_new_owned(cap, kind, size, scan)`과 enum용 `avocet_arena_new_sized(cap, sizer, scan)`, 한 워드 슬롯 | descriptor를 받는 생성 함수와 descriptor 크기의 슬롯. `drop_at`이 태그를 읽으므로 enum 상자의 크기를 런타임이 알 필요가 없다. |
| 클로저 | 한 워드 `CaptureSlot`, `ValueKind`와 해제 함수 등록 | 캡처마다 descriptor를 두어 두 워드 캡처를 허용한다. (`0.1.6-w5` 완료, [객체 구조](../design/codegen/function-values.md#data-structures)) |
| 리스트 | 원소 종류별 해제 함수, `avocet_list_drop_sized` | 유지. 원소 간격과 크기 함수로 필요한 형태를 이미 표현하고, 간접 호출이 성능에 직접 영향을 준다. |

풀의 새 함수에는 `_v1`을 붙인다. 구현 규칙은 다음과 같다.

- 삽입은 값을 소비한다. 교체와 제거는 이전 값의 소유권을 호출자에게 돌려준다. COW 복사는 원소마다 `clone_into`를 한 번 부른다. 지금 풀의 소유권 규칙과 같다.
- `drop_at`은 자식을 지연 해제 목록에 넣고 재귀하지 않는다. [지연 해제](../design/memory/deferred-drop.md)
- `Pool<T>`가 다른 값의 자식일 때는 `Runtime(avocet_arena_drop)`이다. 해제 중에 불린 `avocet_drain_deferred`는 바로 반환하고 바깥쪽 호출이 목록을 비운다. `0.1.6-w4`에서 이관 전에 `reentrancy_tests`로 먼저 검증했다.
- 호출자를 모두 옮긴 뒤 `avocet_arena_new_owned`와 `avocet_arena_new_sized`를 지운다. 이전 ABI로 만든 캐시 오브젝트는 거부한다.

### 4. 스코프에 묶인 값

> **구현 상태:** `0.1.6-w6`에서 구현했다. 규칙은 [명세 3장 규칙 8](../spec/avocet-spec.ko.md#3-메모리-모델-및-배타적-접근-규칙-mvs--perceus)에 있다.

`ffi.View<T>`, `ffi.PinGuard<T>`, `TaskScope`, `TaskHandle<T>`는 스코프를 벗어날 수 없다. 기계 표현은 한 워드지만 상자에 담으면 탈출할 수 있다. 제안 당시에는 레코드 필드의 `ffi.View<u8>?`만 `E6010`이었고, 매개변수의 `ffi.View<u8>?`, `ffi.PinGuard<u8>?`, `Result<ffi.View<u8>, i64>`는 백엔드의 `E4017`만 막았다.

이 금지는 백엔드의 능력이 아니라 언어 규칙이다. 프런트엔드가 옵션, `Result`, 튜플, 레코드, enum, 컬렉션, 제네릭 값 안의 스코프에 묶인 타입을 값이 실제로 탈출하는지와 관계없이 거부한다. FFI 타입에는 기존 `E6010`을, 태스크 타입에는 `E2044`를 쓴다(결정 2). `ffi.Ptr<T>?`는 계속 허용한다. 해제 계획은 이 타입들에 거부 이유를 반환해 이중으로 막는다.

- 분류는 `release_plan.rs`의 `scoped_capability_kind` 하나다. 프런트엔드 검사(`find_stored_scoped`)와 `ReleasePlanner`가 이를 함께 쓰고, 검사 지점은 서로 독립이다.
- 검사는 기존 `E6010`/`E2044` 검사와 같은 MIR 프런트엔드 패스에서 한다. `check`, `run`, `build`(WASM 포함), LSP, MCP가 코드 생성 전에 같은 결과를 쓴다. 제네릭 구체화가 MIR에서 일어나므로 단형화 뒤에도 같은 검사를 한 번 더 한다.
- 핸들 자신의 타입 인자는 저장이 아니다. `TaskHandle<i64?>`는 허용한다.

### 5. 단계

각 단계는 따로 병합하고 검증할 수 있다.

1. `0.1.5-w2`의 `MapValuePlan` 그래프를 공통 `ReleasePlan`으로 승격하고 Cranelift의 잔여 비-Map 분류 함수를 대체한다. 런타임 ABI는 바꾸지 않는다. 좁은 정수 옵션, 제네릭 레코드의 옵션, 튜플과 enum payload의 시간 타입이 지원된다. 계획이 없는 풀 원소는 `E4017`이 된다.
2. LLVM의 `release_kind`를 같은 계획에서 만든다.
3. 풀을 descriptor로 옮긴다. enum과 `Id<T>` 원소를 허용한다.
4. `0.1.5-w5`에서 완료한 `Optional`/`Result` 24바이트 상자에 이어 `Tuple`/`Enum` 상자의 payload 오프셋을 확장하고 클로저 캡처를 descriptor로 옮긴다. `Id<T>`를 `Tuple`/`Enum` 상자와 캡처에 허용한다.
5. 프런트엔드 진단을 추가하고 명세를 고친다.

`Pool<enum>`은 3단계 전까지 크기 함수로 해제하므로 1단계에서 거부하지 않는다.

## Compatibility

- **소스:** 1~4단계는 `E4017`이던 프로그램을 받아들인다. 3단계까지 끝나면 지금 실행되는 프로그램을 새로 거부하지 않는다. 5단계의 대상은 대부분 이미 네이티브 `E4017`로 거부되어 진단 코드와 위치만 바뀐다. 다만 언어 규칙이 되었으므로 백엔드가 막지 않던 두 경우를 새로 거부한다(`0.1.6-w6`에서 기준 커밋과 비교해 확인). 하나는 쓰이지 않는 레코드·enum 선언(`struct G { g: ffi.PinGuard<u8> }`, `enum E { A(TaskHandle<i64>) }`)이고, 다른 하나는 WASM 빌드가 받아들이던 프로그램(`fn f(v: ffi.View<u8>?)`)이다.
- **런타임 ABI:** 생성 코드와 런타임의 버전이 같아야 한다. 풀 생성 함수와 클로저 생성 함수가 바뀐다. 이전 오브젝트와 새 런타임을 섞을 수 없다.
- **공개 API, WIT, JSON:** 바뀌지 않는다.
- **WASM:** 네이티브 콜백 주소를 쓰지 않는다. 계획은 공유할 수 있지만 적용은 WASM-1에서 정한다.

## Alternatives

- **빠진 타입을 위치마다 추가한다.** 변경은 작지만 새 타입마다 같은 누락이 생긴다. `Duration?` 회귀가 그 예다.
- **풀에 크기 함수를 추가한다**(`avocet_list_drop_sized` 방식). enum 누수는 고치지만 한 워드 슬롯이 남아 `Id<T>` 원소를 담을 수 없다. 풀만 먼저 고쳐야 하면 이 방법이 가장 작다.
- **enum 상자를 가장 큰 variant 크기로 맞춘다.** 해제가 단순해지지만 작은 variant의 메모리가 늘고 모든 enum 할당이 바뀐다.
- **`Id<T>`를 별도 상자에 담는다.** 한 워드 슬롯을 유지하지만 핸들마다 할당이 생긴다.
- **리스트도 descriptor로 옮긴다.** 규칙이 하나가 되지만 스칼라 리스트의 빠른 경로를 따로 남겨야 하고, 지금 이 변경이 필요한 형태가 없다.

## Resolved Questions (2026-12-24 승인 결정)

1. **`List(List(Box))` 등 중첩·비정형 리스트 원소 해제 방식:** 기존 고속 리스트 해제 경로(`avocet_list_drop`, `avocet_list_drop_str`, `avocet_list_drop_boxed`, `avocet_list_drop_sized`, `avocet_list_drop_closures`, `avocet_list_drop_lists`)를 유지하면서, 그 외 중첩 리스트(`[[(i64, str)]]`, `[[i64?]]`, `[[[T]]]`, `[Map]`, `[Pool]` 등)를 위해 `ValueDescriptorV1::drop_at` 시그니처(`fn(*mut u8)` 슬롯 포인터)를 재사용하는 범용 런타임 함수 `avocet_list_drop_with_drop_at` 1개를 추가한다.
2. **`TaskHandle<T>?`·`TaskScope`의 상자·컨테이너 저장 규칙:** `ffi.View<T>`·`ffi.PinGuard<T>`와 동일하게 `TaskHandle<T>`·`TaskScope`를 `Optional`·`Result`·`Tuple`·레코드·컬렉션 안에 저장하는 것을 일괄 금지한다. 프런트엔드(`E2044`, 5단계)와 `ReleasePlan`에서 이중 차단한다.
3. **`jit_task::promotable`과 `ReleasePlan` 연계 정책:** `jit_task::promotable`과 `promote_capture`는 공통 `ReleasePlan`의 구조적 소유권 그래프를 재사용하여 승격 가능 여부 및 승격 동작을 도출한다. 별도의 중복 타입 분류 그래프는 도입하지 않는다. 단, 해제 가능성이 태스크 캡처 가능성을 의미하지는 않는다. 스코프 제약, 스레드 간 전달 가능성, Runtime의 스레드 안전성 및 원자적 RC 지원 여부는 별도의 동시성 정책으로 검사한다. 기존 보수적 허용 범위는 안전성이 검증된 타입부터 단계적으로 확장한다.
4. **`Pool<T>` 1-word 원소 전용 빠른 경로 기준:** 3단계(`0.1.6-w4`)에서 먼저 `ValueDescriptorV1` 통합 경로로 구현한 뒤 15회 교대 벤치마크에서 1-word 풀 조회·삽입에 유의미한 회귀(`> 3%`)가 확인될 때만 1-word 전용 빠른 경로(`stride <= 8`)를 추가한다.

## Verification

> **검증 상태 (`0.1.6-w7`, Linux):** 타입×위치 행렬은 Map 밖 9개 위치 × 54개 타입 486칸이 모두 실행되고 세 백엔드에서 일치한다([`memory_storage_matrix_e2e.rs`](../../crates/avocet-cli/tests/memory_storage_matrix_e2e.rs)). Map 위치는 [`collections_map_matrix_e2e.rs`](../../crates/avocet-cli/tests/collections_map_matrix_e2e.rs)가 맡는다. 엄격 할당 감사, ASAN·LSan, `Pool<Msg>` 100만 회 최대 메모리 무증가를 [감사 보고서](../reports/memory-audits/0.1.6-w7-value-storage-memory-safety.md)에, 풀·리스트·클로저 성능 비교와 커밋별 회귀 분해를 [성능 보고서](../reports/benchmarks/0.1.6-w7-value-storage-linux.md)에 기록했다. Windows 재검증은 `0.1.6-w8`에서 한다.

- 타입과 위치의 조합을 표로 만들어 테스트를 생성한다. 타입은 스칼라, 좁은 정수, `str`, 시간 타입, `Id<T>`, 레코드, 제네릭 레코드, 튜플, enum, 리스트, 맵, 풀, 함수 값과 이들의 옵션·`Result`다. 위치는 지역 변수, 매개변수, 반환값, 레코드 필드, 튜플, enum payload, 리스트, 맵, 풀, 클로저 캡처다. 모든 칸이 실행되거나 문서화한 이유로 `check`에서 거부된다.
- 실행되는 모든 칸이 strict allocation audit와 ASAN·LSAN을 통과한다. JIT, Debug, LLVM Release의 결과가 같다.
- 첫 번째 불변식을 계획을 도출할 수 있는 위 타입 전체에서 검사한다.
- `Pool<Msg>`를 100만 번 만들고 버려도 최대 메모리가 늘지 않는다. 크기 함수를 넣기 전에는 약 58 MB가 남았다.
- 풀, 리스트, 클로저 벤치마크를 단계 전후로 같은 환경에서 측정하고 차이를 보고서로 남긴다.
- Motivation의 표에 있는 Cranelift 분류 함수가 없어지거나 계획을 읽기만 한다.
- 스코프에 묶인 값을 담는 모든 위치(매개변수, 바인딩, 생성식, 필드, enum payload, 반환 타입, 제네릭 구체화)를 프런트엔드가 `E6010`/`E2044`로 거부하고, `ReleasePlan`도 같은 타입을 따로 거부한다. `check`와 `build`의 진단이 같다.
