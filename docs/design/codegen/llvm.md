---
title: LLVM Release 백엔드
id: DESIGN-CG-004
type: design
status: active
implementation: partial
since: v0.1.0
last-reviewed: 2027-01-02
related: [ARCH-COMP-001, DESIGN-CG-001, DESIGN-CG-002, DESIGN-CG-003, DESIGN-MEM-006, ADR-0003, ADR-0012, ADR-0026, RFC-0003, RFC-0012]
---

# LLVM Release 백엔드

## Overview

수치 트랩의 소스 위치는 MIR 본문의 원본 소스와 연산 범위에서 계산해 LLVM 트랩 호출에 전달한다. `std.par`의 중첩 식은 각 연산의 위치를 보존한다. [구현](../../../crates/avocet-codegen-mlir/src/trap_site.rs) · [회귀 테스트](../../../crates/avocet-cli/tests/llvm_values_and_traps_e2e.rs)


호스트 네이티브 실행 파일의 Release 빌드는 [ADR-0026](../../adr/0026-strict-llvm-release-policy-and-async-lowering.md)에 따라 기본적으로 모든 구체 함수를 LLVM `-O3`로 컴파일한다(fail-closed). LLVM 도구가 없거나 LLVM으로 하강할 수 없는 함수가 있으면 종료 코드 `2`와 함께 원인·설치 안내를 보고하며 실패한다. 명시적으로 `--allow-cranelift-fallback`을 전달한 경우에만 함수 단위로 LLVM과 Cranelift를 섞어(또는 LLVM 부재 시 전체 Cranelift로) 링크한다.

## Invariants

- 프로그램의 결과는 어느 백엔드가 함수를 만들었는지와 관계없이 같다.
- LLVM에서 만드는 함수는 모든 타입과 연산에 실행 가능한 하강이 있어야 한다. 하나라도 없으면 기본 Release 빌드에서는 오류로 실패하고, `--allow-cranelift-fallback`이 지정된 경우에만 함수 전체를 Cranelift로 보낸다.
- Cranelift에 남긴 함수는 이름과 이유를 항상 보고한다. 조용히 바꾸지 않는다.
- 실행용 IR에는 증명된 속성만 붙인다. 참조 카운팅 호출의 영향을 받는 포인터에는 `noalias`를 생략한다.
- 같은 바이트를 서로 다른 TBAA 태그로 접근하지 않는다. 리스트 헤더 바이트는 `list.header`로만, 원소 버퍼 바이트는 `list.elem`으로만 태그하고, 확신할 수 없는 접근에는 태그를 붙이지 않는다.
- 정수 산술의 범위 초과와 0으로 나누기는 [공통 검사 하강 계약](value-representation.md)에 따라 Debug와 같은 진단으로 끝나야 한다.

## Algorithms

1. MIR을 `avocet` MLIR 방언으로 바꾸고 최적화한다. MLIR은 Rust 자료 구조이며 내장 검증기가 검사한다. 검증기와 계약 범위 최적화는 같은 [지배자 트리](../../../crates/avocet-mir/src/dominators.rs) 구현을 쓰지만 [결과는 공유하지 않는다](../mir/analysis-sharing.md#invariants). 검증을 여러 번 하므로, 블록마다 지배자 집합을 만들어 시간과 메모리가 블록 수의 제곱으로 늘지 않게 한다.
2. 함수마다 타입과 연산을 검사해 LLVM과 Cranelift로 나눈다.
3. LLVM 함수의 텍스트 IR을 만들고 구조를 검증한다.
4. `clang -O3` 또는 `llc -O3`로 오브젝트를 만든다.
5. Cranelift 오브젝트와 링크한다. 프로그램 진입점은 Cranelift 오브젝트에 있다.

작업 공간은 모듈마다 LLVM 오브젝트를 하나씩 만들고, 모듈들의 `clang`을 CPU 수만큼 병렬로 실행한다. 각 오브젝트는 `target/release/llvm-objects`에 키(컴파일러와 버전, `avocet` 실행 파일, LLVM IR 전문)와 함께 한 파일로 저장하고, 키가 같으면 다음 빌드가 재사용한다. 그래서 모듈의 IR은 그 모듈의 입력으로만 정해져야 한다. 임시 이름의 번호는 모듈 출력기마다 0부터 센다. 파일은 임시 파일을 이름 바꾸기로 교체하므로 동시에 빌드해도 키와 다른 오브젝트가 짝지어지지 않는다. [LLVM 오브젝트 캐시](../../guides/avocet-build.md#llvm-오브젝트-캐시) 모듈 간 호출에 쓸 수 있는 함수(native exports)는 빌드 전 네이티브 검사([`native_codegen_selection`](../../../crates/avocet-codegen-cranelift/src/support/project.rs))의 결과를 그대로 쓰며, Cranelift 오브젝트를 미리 만들어 구하지 않는다. 다른 모듈의 함수는 [모듈 ABI](abi-lowering.md#모듈-심볼)로 호출한다. 각 모듈은 직접 가져온 모듈뿐 아니라 작업 공간 모든 모듈의 레코드와 enum을 정규화된 이름으로 본다. Cranelift 작업 공간 빌드와 같은 [`avocet_mir::project_types`](../../../crates/avocet-mir/src/project_types.rs)를 사용하므로, 가져온 레코드 안에 가져오지 않은 모듈의 레코드가 들어 있어도 두 백엔드가 같은 배치로 해제한다. [실행 검증](../../../tests/workspaces/llvm_transitive_records)

## Interfaces and Contracts

C 구조체 포인터 필드 읽기는 HIR이 대상 데이터 모델에서 계산한 바이트 오프셋을 그대로 사용한다. 필드의 C 저장 폭으로 읽고 좁은 정수는 부호에 따라 확장하며, 포인터의 null은 옵션의 `none`이다. C 메모리는 외부 호출에서 바뀔 수 있으므로 접근에 리스트 TBAA, `noalias`, `invariant.load`를 붙이지 않는다. 정렬을 증명하지 못하므로 보수적으로 1바이트 정렬을 사용한다. [명세](../../spec/avocet-spec.ko.md#71-c-ffi-use-c) · [Cranelift 읽기](../../../crates/avocet-codegen-cranelift/src/support/ffi.rs) · [LLVM 하강](../../../crates/avocet-codegen-mlir/src/llvm_lower.rs) · [실행 및 IR 검증](../../../crates/avocet-cli/tests/ffi_lists_and_structs_e2e.rs)

`f32`·`f64`의 `sqrt()`와 `std.math.sqrt`는 같은 단항 MIR로 하강하며 LLVM은 해당 정밀도의 `llvm.sqrt`를 사용한다. Cranelift와 WASM을 포함한 실행 일치는 [`stdlib_math_sqrt_e2e.rs`](../../../crates/avocet-cli/tests/stdlib_math_sqrt_e2e.rs)에서 검증한다. `std.par` CPU 커널도 같은 연산을 사용한다. GPU 커널은 아직 이 연산을 `E5010`으로 거부한다.

| 항목 | 내용 |
| --- | --- |
| 빌드 요약 | `llvm-modules=i/m`은 LLVM이 전부 만든 모듈 수, `llvm-fns=k/n`은 LLVM이 만든 함수 수 |
| 도구 탐색 | `AVOCET_LLVM_CLANG`, `PATH`, Windows 기본 설치 경로 순서 |
| `MLIR->LLVM` 요약 | 실행 모듈과 별개인 분석 파이프라인의 통계다. `--verbose`일 때만 분석을 실행한다. 백엔드 선택, 지원 여부, 종료 코드에 영향을 주지 않으며, 분석이 실패하면 이유를 요약에 적는다. |
| `--emit-llvm-ir` | LLVM이 컴파일한 IR을 저장한다. 전체가 Cranelift로 빌드되면 분석을 실행해 분석용 IR을 저장하고, 이때 분석이 실패하면 빌드도 실패한다. |

이름이 같은 `impl` 메서드는 수신 타입으로 한정한 CFG 본문과 각각의 네이티브 심볼로 컴파일한다. 호출이 참조를 빌리는지 넘기는지는 [Perceus](../memory/perceus.md#algorithms)가 해당 메서드의 매개변수 방식으로 정한다. [실행 검증](../../../crates/avocet-cli/tests/memory_impl_method_ownership_e2e.rs)

`mut` 매개변수는 호출자 변수의 주소를 받는다. 호출된 함수가 대입이나 COW로 힙 객체를 교체해도 호출자가 새 객체를 보아야 하기 때문이다. 예외는 [`direct_list_params`](../../../crates/avocet-codegen-mlir/src/lower/slots.rs)가 교체하지 않음을 증명한 `mut [i64]`다. MIR에는 교체할 수 있는 명령(대입, `make_unique`, 내장 변경 메서드, 교체하는 함수로의 `mut` 전달)이 모두 드러나므로, 프로그램 전체에서 이런 명령이 없는 매개변수만 리스트 포인터를 받는다. 원소 쓰기는 호출자가 단독 소유로 만든 리스트에 남는다. 이 예외가 없으면 `sort_bench`가 0.046초에서 0.062초로 느려지고 경계 검사 제거가 4건에서 0건이 된다(Linux x86-64).

동기 함수에서 `ffi.addr_of`로 주소를 넘기는 지원된 지역 변수는 진입 블록의 8바이트 정렬 슬롯에 두고, 모든 읽기와 쓰기가 그 슬롯을 통한다. 외부 호출이 슬롯을 바꿀 수 있으므로 주소와 슬롯 접근에 `noalias`, `readonly`, `nocapture`, TBAA 또는 invariant 약속을 붙이지 않는다. 좁은 정수는 Cranelift와 같이 한 워드에 저장하며 읽을 때 선언된 폭으로 잘라 부호 또는 0 확장한다. C가 더 좁은 폭으로 쓰면 나머지 바이트는 유지된다. 문자열 리터럴을 C 문자열로 넘길 때 정적 객체의 고정과 해제는 런타임에서 아무 작업도 하지 않는다. 포인터 출력, 반복·분기, 중복 별칭, `defer`와 방출 IR은 [`ffi_llvm_addr_of_e2e.rs`](../../../crates/avocet-cli/tests/ffi_llvm_addr_of_e2e.rs)가 검사한다. 비동기 함수의 `ffi.addr_of`는 아직 명시적으로 거부한다.

네이티브 맵 읽기 `m[key]`는 MIR의 `value.__map_get`을 `avocet.map_get`으로 하강한다. 맵 생성과 동일하게 `i64`·`bool`·`str` 키와 공통 `MapValuePlan`이 기술하는 모든 구체 값 타입을 허용한다. [런타임 조회](../../../runtime/avocet-rt/src/values.rs)는 맵과 키를 빌리고 성공 시 소유한 값 하나를 출력 슬롯에 쓴다. 함수 진입 블록에 슬롯을 확보해 반복문에서 재사용한다. 성공 경로만 값을 읽으며 추가 복제 없이 MIR의 해제 규칙을 따른다. 실패하면 `E3099`(`map key not found`)로 중단한다. `m[key].field`, `m[key].0`, `m[key].len`, `m[key].name.len()`, `m[key][i]` 같은 투영(`MirPlace::Index` on `Ty::Map`)은 `avocet.map_lookup_borrowed`로 하강해 [`avocet_map_lookup_borrowed_v1`](../../../runtime/avocet-rt/src/values.rs)을 호출하므로 중간 값을 복제·해제하지 않고 바로 빌려 읽으며, 없는 키는 동일하게 `E3099`로 중단한다. `requires`·`ensures`·`assert` 계약식의 `m.len`도 `avocet.map_len`으로 하강한다([`map_projections_contracts.avo`](../../../tests/llvm_values/map_projections_contracts.avo)). `Map.keys()`는 같은 키·값 조건에서 `avocet.map_keys`로 하강해 [`avocet_map_keys_v1`](../../../runtime/avocet-rt/src/values.rs)을 호출하고, Cranelift와 같은 원소 간격(`bool` 1바이트, 그 밖 한 워드)의 소유 리스트를 받는다. 문자열 키는 새 문자열로 복사된다. 직접 Map 순회와 Map의 eager `enumerate()`는 [스냅샷을 빌리는 커서](../mir/iteration-plan.md#native-llvm-map-cursor)를 사용한다. 커서는 동기 함수의 스택 또는 코루틴 프레임에 배치한다. [실행 검증](../../../crates/avocet-cli/tests/llvm_pools_and_maps_e2e.rs) · [범용 맵 저장으로의 확장](../../roadmap/schedule-0.1.4.md)

[ADR-0009](../../adr/0009-list-index-out-of-bounds.md)와 [ADR-0014](../../adr/0014-list-index-write-bounds.md)에 따라 리스트 읽기·쓰기 검사는 원본 위치를 보존하고 실패하면 인덱스와 실제 길이를 공통 헬퍼로 전달한다. 인덱스 쓰기는 범위 검사 성공 뒤에만 원소 저장소와 참조 카운트를 변경한다. 실행용 LLVM과 WASM 경로는 공통 [`bounds_flow.rs`](../../../crates/avocet-codegen-mlir/src/bounds_flow.rs)의 흐름 민감 must-분석을 사용한다. 이 분석은 이미 통과한 `(리스트, 인덱스)` 쌍뿐 아니라 런타임이 검사한 순수 계약 클로즈 본문(`$requires$*`), 분기 간선 비교, 오버플로 검사형 비음수 산술에서 도출된 `0 <= idx <= upper < list.len` 불변식을 슬롯 대입·변경 호출 시 보수적으로 무효화하며 전파해 증명된 경계 검사를 제거한다. 남는 경계 트랩 분기는 `!prof !9011`(`1:2000`)과 `unreachable`로 닫고 `avocet_trap_list_bounds*` 선언에 `cold`를 붙인다.

[`hot_opt.rs`](../../../crates/avocet-codegen-mlir/src/hot_opt.rs)는 모듈 내부의 순수 리프 계약 클로즈 함수(`$requires$`·`$ensures$`·`$invariant$`)에 대한 비재귀 호출을 일반 호출로 취급하지 않고 본문 연산 수만 합산해, 경계 검사가 있는 핫 리프 함수(`sift_down` 등)가 `alwaysinline`에서 탈락하지 않게 한다. 또한 [`bounds_flow.rs`](../../../crates/avocet-codegen-mlir/src/bounds_flow.rs)의 단독 소유 리스트 흐름 분석은 새로 생성되어 별칭·공유되지 않은 지역 리스트 슬롯의 중복 `avocet.make_unique`를 제거하고, 빈 리스트 생성 직후 단일 블록 계수 루프(`while i < n`에서 `i += 1`과 무조건 `push`)로 채우는 경우 `avocet.alloc_list`에 초기 용량(`initial_capacity`, 최대 1,048,576)을 부여해 반복 재할당을 줄인다.

[ADR-0012](../../adr/0012-llvm-list-tbaa.md)에 따라 리스트 접근에 TBAA 메타데이터를 붙인다. 모듈은 루트 `avocet tbaa` 아래 `list.header`와 `list.elem` 스칼라 타입과 두 접근 태그를 한 번 내보낸다. 리스트 길이 적재, `push` 빠른 경로의 길이·용량 적재와 길이 저장, 원소 경로의 데이터 포인터 적재는 `list.header`를 받는다. 인라인 원소 읽기, `i64` 원소 쓰기, `push` 빠른 경로의 원소 저장은 `list.elem`을 받는다. 레코드 필드, 스택 슬롯, 스택 리스트 초기화, 참조 카운트 헤더, FFI 고정 경로처럼 그 밖의 접근은 태그 없이 둔다. 원소 쓰기가 헤더를 바꿀 수 없다는 사실로 LLVM은 반복문 안의 헤더 적재를 재사용하고 같은 길이를 쓰는 범위 검사를 정리한다. 런타임 호출은 여전히 메모리를 바꿀 수 있으므로 버퍼를 다시 할당하는 경로 뒤에는 헤더를 다시 읽는다.

FBIP 재사용(`drop_reuse`의 `header == 0` 빠른 경로와 `switch_reuse`의 유효 토큰 분기), COW 단독 소유 빠른 경로(`make_unique`), 수치·경계·불변식 트랩 검사는 공통 분기 가중치 메타데이터(`!prof !9010`, `2000:1`)를 붙여 LLVM이 빠른 경로를 직선 fallthrough로 배치하도록 유도하며, 트랩과 느린 재사용 런타임 선언에는 `cold` 속성을 붙인다. [FBIP 불변식](../memory/fbip.md#invariants)에 따라 `drop_reuse`가 반환하는 모든 non-null 재사용 토큰은 헤더가 이미 `0`이므로, LLVM `alloc_at`의 토큰 경로는 헤더 `0`을 다시 쓰지 않고 바뀐 필드만 저장한다. `drop_reuse` 인라인 빠른 경로의 헤더 읽기는 `monotonic` 원자 적재를 사용하며, `SharedAtomic` 객체는 `kind` 비트가 `0`이 아니므로 항상 느린 런타임 경로의 `Acquire` 동기화를 거친다.

네이티브 리스트 읽기는 [공통 값 배치](../memory/value-layout.md)와 런타임의 리스트 헤더 오프셋을 사용한다. 범위 검사가 통과하거나 앞선 패스가 유효한 범위를 증명하면, 원소 버퍼에 `index × stride`를 더해 원소를 해당 타입의 폭과 정렬로 읽는다. 중첩 리스트의 바깥 원소는 행 포인터다. 행을 읽은 뒤 행의 배치를 사용해 안쪽 원소를 읽는다. 읽기는 값을 빌리며, 원소가 읽기 이후에도 살아 있어야 할 때 필요한 참조 카운트 조작은 MIR이 결정한다.

재귀 `enum`을 포함한 모든 구체 `enum` 생성(`avocet.enum_variant`, `avocet.enum_new`)과 `match`(`avocet.variant_tag`, `avocet.variant_field`), 복사·COW·해제는 공통 [`ReleasePlan`](../memory/release-plan.md)과 [`ValueLayouts`](../memory/value-layout.md)를 그대로 따른다. [`lower/layout.rs`](../../../crates/avocet-codegen-mlir/src/lower/layout.rs)의 `native_enum_variant`는 `release_layout`이 유효한 모든 구체 `enum`(직접 재귀, 구조체·구조체 리스트·옵션·튜플·Map을 거친 재귀, 두 `enum`의 상호 재귀, 제네릭 재귀 `enum`)을 허용한다. [`llvm_lower.rs`](../../../crates/avocet-codegen-mlir/src/llvm_lower.rs)는 `encode_release_plan`의 역참조(`#n`/`^n`)에서 스캐너 심볼을 본문 방출 전에 등록해 자기 참조·상호 재귀 스캐너를 만들고, 크기가 변하는 `enum`에는 `null`을 안전하게 처리하는 태그별 sizer를 붙인다. 해제는 재귀 호출 대신 기존 [지연 해제](../memory/deferred-drop.md) 경로(`avocet_drop_deferred`, 스캐너 내부 `avocet_enqueue_deferred_child`, 상자 리스트 `avocet_list_drop_boxed`·`avocet_list_drop_sized`, 중첩·범용 리스트 `avocet_list_drop_with_drop_at`, 맵 `avocet_map_drop_v1`)를 사용해 깊은 값에서도 O(1) 호출 스택을 유지하며, 기존 리스트 재귀 `enum`(`Column([Node<M>])`)의 `B(^n)` 해제 경로는 바꾸지 않는다. 다형 재귀(계획 깊이 128·노드 4096 초과), 스코프 한정 타입 저장, 지원하지 않는 Map 키처럼 `ReleasePlan`이 표현할 수 없는 형태는 프런트엔드와 네이티브 검사에서 소스 위치가 있는 진단(`E4017`·`E6010`·`E2044`)으로 거부한다. [실행 검증](../../../crates/avocet-cli/tests/llvm_recursive_enum_e2e.rs) · [픽스처](../../../tests/llvm_values/recursive_enums.avo)

원소 간격과 크기는 MLIR 원소 타입이 아니라 공통 값 배치에서 온다. `list_push`·리스트 초기화 연산은 `elem_size` 속성을 싣고, 인라인 한 워드 경로는 간격과 크기가 모두 8일 때만 쓴다. 배치 크기가 0인 원소(현재 `()`)는 메모리를 읽거나 쓰지 않는다. `push`는 런타임이 길이만 늘리고, 인덱스 읽기는 범위 검사 뒤 상수를 내며, 인덱스 쓰기는 범위 검사와 COW 뒤 아무것도 저장하지 않는다. 스택에 두는 리터럴(`stack_list`)은 헤더와 길이만 쓰며, Release의 함수 선택도 `elem_size`가 0이면 한 워드 간격을 요구하지 않는다. 이 규칙은 `()`만이 아니라 배치 크기가 0인 모든 원소 타입에 적용된다. `[bool]`의 `push`도 1바이트 간격으로 하강한다. [실행 검증](../../../tests/llvm_values/zero_sized_lists.avo), [리터럴 검증](../../../tests/llvm_values/zero_sized_list_literals.avo)

레코드와 튜플의 필드도 같다. 공통 배치는 크기 0인 필드에 바이트를 주지 않으므로 그 오프셋은 다음 필드의 오프셋이나 레코드 크기와 같다. 생성 연산(`alloc_struct`, `stack_struct`, `tuple`, 재사용 할당)은 그런 필드에 `field_size_<i>` = 0을 싣고 LLVM은 저장을 내지 않는다. 필드 읽기는 상수가 되고 필드 쓰기는 사라진다. 클로저 캡처의 `value_size_<i>` = 0과 같은 규칙이다. enum payload와 옵션·`Result` 상자는 payload마다 최소 한 워드를 두므로 해당하지 않는다. `0.1.6-w7` 이전에는 한 워드를 저장해 이웃 필드를 덮거나 레코드 끝을 넘었다(ASAN 감사에서 발견). [실행 검증](../../../tests/llvm_values/zero_sized_fields.avo)

리스트 `__slice(start, end)`는 `avocet.list_slice`로 하강하고 `avocet_list_slice`를 호출한다. 상자 목록(`AvocetList`)과 고유 크기로 저장한 스칼라 목록(`[i64]`, `[f64]`, `[bool]`, `[i32]`, `[u8]` 등)을 받으며, 결과는 입력과 같은 목록 타입이다. 런타임이 원소 stride를 보존해 `start..end` 범위를 복사하며 경계는 런타임과 동일하게 입력 길이에 맞춰 제한한다. 원소가 참조 카운트 대상이면 결과 목록의 각 원소에 `avocet_list_dup_elems`를 호출한다. 이는 Cranelift의 `CoreShared` 메서드 호출 규칙과 같다. 이 연산을 포함한 정렬 함수도 함수 전체를 LLVM으로 내릴 수 있다.

`str`, 리스트, Map, `std.arena.Pool`의 `len` 필드는 `i64`로, `std.arena.Id`의 `index`·`generation` 필드는 `u32`로 타입이 정해진다. 좁은 정수(`i8`..`u32`, `Id.index`·`Id.generation` 포함)는 선언된 부호성에 따라 `i64`로 확장되어 문자열 보간(`avocet.str_interp`)이나 C 함수의 정수 인자(`ffi { c.f(s.as_c_str(), s.len) }`)로 쓰여도 LLVM이 그대로 하강한다. [보간 검증](../../../tests/llvm_values/len_interpolation.avo)

내장 `str` 메서드는 `avocet.str_method`로 하강해 Cranelift 네이티브 경로와 같은 런타임 함수를 호출한다. 인자는 빌리고 새 값을 돌려받는다. `chars()`, `split(sep)`, `lines()`는 [`avocet_str_chars`·`avocet_str_split`·`avocet_str_lines`](../../../runtime/avocet-rt/src/core.rs)가 만든 새 문자열들의 소유 `[str]` 목록(`AvocetList`)을 받는다. 빈 구분자는 `chars()`와 같다. `__find`, `__is_int`, `__to_int`, `__is_float`, `__to_float`, `__fmt`도 같은 경로로 하강한다. `[str]`의 `join(sep)`(MIR `__join`)은 `avocet.str_join`으로 하강해 `avocet_str_join`을 호출하고 목록과 구분자를 빌려 새 문자열을 받는다. 받은 값의 해제는 MIR의 규칙을 따른다. [실행 검증](../../../tests/llvm_values/str_split_join.avo)

동기 표준 라이브러리 호출(`std.fs.*`, `std.path.*`, `std.env.*`, `std.io.*`, `std.url.*`, `std.mime.*`, `std.process.*`, `std.net.*`, `std.http.*`, `std.db.*`, `std.tensor.*`), 값 형식화(`__fmt`, `__to_fixed`), 리스트 런타임 메서드(`__reversed`, `__concat`, `__sorted_i64`/`u64`/`f64`/`str`, 참조 카운트 원소는 `dup_elements`로 `avocet_list_dup_elems` 호출)와 `std.json.encode`/`decode`·`std.http.get_json`(컴파일 타임 `JsonType` 스키마 문자열 동반)은 `avocet.rt_call`로 하강해 `avocet_rt::CORE_FNS`의 `CoreAbi`(`I64`/`I32`/`F64`) 시그니처를 그대로 호출한다. `std.time.*` 생성자(`sec`, `ms`, `us`, `ns`, `secs_f64`, `now`, `unix_ms`, `sleep`)와 `Duration`/`Instant` 메서드(`as_*`, `mul`, `div`, `abs`, `to_str`, `elapsed`, `since`, `plus`)도 Cranelift `jit_sys`와 같은 64비트 나노초 연산 및 런타임 호출로 하강한다(`0.1.7-w8`).

`async fn`과 구조적 동시성(`task.scope`, `task.spawn`, `task.timeout`, `task.__await`, `task.__cancel`, `task.is_cancelled`, `promote_atomic`)은 Cranelift `jit_task`와 같은 `avocet_task_*` 런타임 ABI로 LLVM IR을 생성한다(`0.1.7-w9`, [ADR-0026](../../adr/0026-strict-llvm-release-policy-and-async-lowering.md)). 각 `async fn`은 외부 호출 규약을 동기 함수와 같게 유지하는 래퍼 함수와 `__poll(ptr %frame) -> i64` 코루틴 상태 기계 함수 한 쌍을 내보낸다. 이미 취소된 태스크가 호출하면 래퍼는 본문을 실행하지 않고 0을 반환한다. 이 값은 결과가 아니므로 읽으면 안 된다. 프런트엔드가 모든 비동기 호출에 `await`를 요구하고(`E4029`), MIR이 `await` 뒤에 넣는 취소 검사가 값을 읽기 전에 태스크를 끝낸다. 태스크 클로저의 본문인 호출(`|| f(x)`)도 HIR에서 `await`로 하강한다([`async_calls.rs`](../../../crates/avocet-hir/src/lower/async_calls.rs)). 이 규약은 Cranelift도 같다. 래퍼는 0으로 초기화된 프레임(반환값, 상태 번호, 지역 변수·임시 값 슬롯 순서이며 각 슬롯의 크기는 타입을 따른다)에 매개변수를 저장한 뒤 `avocet_task_run(poll, frame)`을 호출하고 완료 시 결과를 반환한다. `__poll`은 모든 지역 변수와 임시 값을 프레임 슬롯에 직접 배치하므로 `task.sleep_ms(delay)` 정지 지점에서 상태 번호만 기록하고 `delay > 0`이면 즉시 반환하며, 재개 시 진입 `switch`가 해당 재개 블록으로 바로 분기한다. 주소로 받는 `mut` 매개변수는 그 주소를 프레임에 두고(`avocet.async_param_ref_<i>`) `__poll`이 진입할 때마다 읽어 호출한 쪽의 자리를 직접 고친다. 래퍼가 완료나 취소까지 기다리므로 주소는 그동안 유효하다. Cranelift는 값을 프레임에 복사해 고치고, 래퍼가 `avocet_task_run` 뒤에 되써 넣는다. 그 사이에는 배타성 규칙 때문에 아무도 그 자리를 읽지 못하므로 두 방식의 결과는 같다. 태스크 결과와 캡처는 런타임에 한 워드로 전달하므로 두 워드인 `Id<T>`는 `E4017`로 거부한다. `promote_atomic`은 `ReleasePlan`의 구조적 소유권 그래프를 따라 `avocet_promote_atomic`·`avocet_promote_list`를 호출해 캡처 트리를 원자적 RC로 승격한다. `task.__spawn$`·`task.__timeout$`은 캡처 힙 값을 `dup`해 스택 배열에 담은 뒤 워커용 poll 어댑터(결과·트랩 기록 및 오류 시 형제 취소)와 `ReleasePlan` 기반 cleanup 어댑터를 생성해 `avocet_task_spawn_words`에 전달한다.

비호스트 네이티브 교차 타깃(`--target <비호스트>`) 또는 `--emit-obj`는 기존 Cranelift 경로를 사용한다. 호스트 실행 파일 `--release`에서 LLVM 도구가 없거나 미지원 함수가 있으면 기본값으로 실패(종료 코드 2)하고, `--allow-cranelift-fallback`을 지정할 때만 Cranelift 전환을 허용한다.

### 매우 큰 함수

`clang -O3`의 시간은 함수 길이보다 빠르게 는다. MIR 명령이 10,000개에서 20,000개로 늘면 2.3~4.6배가 된다. 정책은 다음과 같다.

- **경고한다.** MIR 명령과 종결자가 10,000개를 넘는 함수는 `W7001`로 보고한다. [`large_functions.rs`](../../../crates/avocet-mir/src/large_functions.rs)가 공통 MIR에서 검사하므로 [ADR-0022](../../adr/0022-build-and-run-diagnostic-reports.md)에 따라 `check`, `build`, `run`, `test`와 언어 서버가 같은 경고를 낸다.
- **기준은 MIR 명령 수다.** 이 크기에서 `clang`이 0.4~1.7초 걸린다. 분기가 없는 본문은 아무리 길어도 블록이 하나이므로 블록과 간선 수는 기준이 될 수 없고, LLVM IR 명령 수는 Release에서만 알 수 있으며, 줄 수는 한 줄의 양에 좌우된다([측정](../../reports/benchmarks/large-function-policy-windows.md)).
- **최적화 수준을 낮추지 않는다.** `-O1`은 시간을 약 20%만 줄이고 `-O0`은 실행 성능을 잃는다. 크기에 따라 같은 코드의 성능이 조용히 달라지지 않게 하고, 함수를 나눌지는 사용자가 정한다.

제네릭 함수의 인스턴스는 선언 하나에 경고 하나로 합친다. 인라인 `test`는 LLVM이 컴파일하지 않으므로 세지 않는다.

### 계약의 진입 스냅샷

`requires` 검사 뒤에 [`old(expr)`의 함수](../mir/contract-clauses.md)를 호출하고, 각 발생 위치에 대응하는 임시 값에 보관한다. 비동기 함수는 이 값을 poll 프레임에 보관한다. `ensures`는 정상 반환과 `?` 전파에서 진입 스냅샷을 읽는다. 참조 카운트 값의 해제와 뒤따르는 쓰기의 COW 검사는 다른 소유 임시 값과 같다.

사후 조건 위반은 `E3013`으로 종료한다. [계약 명세](../../spec/avocet-spec.ko.md#5-계약contract-및-인라인-테스트) · [백엔드 회귀](../../../crates/avocet-cli/tests/language_contract_old_values_e2e.rs)

### `std.par` CPU 커널

공통 MIR([`par_kernel.rs`](../../../crates/avocet-mir/src/par_kernel.rs))은 `map`, `zip_map`, `reduce` 커널 내부의 비재귀 순수 스칼라 사용자 함수 호출(같은 모듈과 다른 모듈, 연쇄 호출, 지역·모듈 상수 접기, 이른 `return`의 분기식 정규화 포함)을 인라인 스칼라 커널 본문으로 전개한다. 인자는 호출 위치에서 왼쪽부터 한 번씩 새 지역 변수에 묶어 단일 평가와 이름 충돌 방지를 보장한다. 제네릭 함수는 호출의 타입 인자로 검사하고 펼친다. 다른 모듈의 제네릭 함수는 타입 매개변수를 남긴 본문을 받아 호출하는 쪽에서 타입을 채운다. 재귀 호출, 커널 안전 규칙(`E5010`) 위반, 호스트 표준 라이브러리 호출, 커널 하강이 지원하지 않는 호출(`E4017`)은 `check`에서 위치와 함께 거부한다.

커널 안전 규칙은 지키지만 인라인 커널로 나타낼 수 없는 커널이 있다. 본문이나 부르는 함수에 반복문, 가변 지역 대입, `match`, 계약, `mut` 매개변수가 있거나 펼친 크기가 한도를 넘는 경우다. `par_kernel.rs`의 `run_as_loop`가 이런 호출을 MIR에서 일반 반복문으로 바꾼다. 커널은 반복문 안의 일반 코드가 되므로 모든 백엔드가 소유권, 트랩, 계약을 다른 코드와 똑같이 처리한다. `zip_map`의 길이 검사와 인자의 평가 순서는 그대로다. 이 커널에는 SIMD와 GPU 오프로드를 적용하지 않는다. 캡처한 변수를 바꾸는 커널과 커널 클로저 안의 `return`은 `E4017`이다.

[`native_par.rs`](../../../crates/avocet-codegen-mlir/src/native_par.rs)는 전개된 인라인 스칼라 람다를 실행용 MLIR로 하강한다. 지역 값은 호출 시 읽고 람다 객체를 할당하지 않는다. 반복 범위는 첫 리스트의 길이로 한정한다. `zip_map`의 공통 MIR 길이 검사 또는 길이 증명이 두 번째 입력의 경계를 보장한다. 결과 리스트는 원소의 저장 폭으로 한 번 할당하며, 입력과 결과의 수명은 공통 MIR 해제를 따른다. 산술, 변환, 분기, 비트 연산, 검사형 시프트(`avocet.checked_shift`, `E3024`), 부동소수점 `min`·`max`(`avocet.float_minmax`), 정수·부동소수점 `clamp`(`avocet.checked_clamp`, `E3025`)는 커널 밖의 일반 코드와 같은 검사, NaN·부호 있는 0 규칙, 단축 평가를 사용한다.

양쪽 네이티브 백엔드는 공통 패턴 검사로 affine map, scale-add, 부동소수점 합과 `f64` 내적의 SIMD 런타임을 선택한다. SIMD 계수 끌어올리기와 LLVM 융합은 트랩 가능성이 없는 부동소수점 커널(증명된 상수 경계의 `clamp`와 부동소수점 `min`·`max` 포함, 동적 `clamp` 경계와 검사형 정수 연산 제외)에만 적용하므로 빈 입력에서의 평가 생략과 트랩 순서를 보존한다. LLVM은 인접한 map 계열 호출과 `map` 또는 `reduce`가 트랩 없는 부동소수점 커널이고 중간 리스트를 한 번만 쓸 때 융합한다. 제자리에서 계산 순서를 바꿔도 되는 경우에만 중간 리스트를 생략한다. 실행용 모듈의 지원 검사 결과가 호스트 Release 빌드 여부를 결정한다. [언어 명세](../../spec/avocet-spec.ko.md#62-mlir-데이터-병렬화-stdpar--cpu-simd--gpu-오프로드) · [백엔드 회귀](../../../crates/avocet-cli/tests/compute_llvm_std_par_e2e.rs) · [검증 기록](../../hotfix/completed/2026-12-26-llvm-std-par.md)

### Python FFI 동적 브리지

[`lower/py.rs`](../../../crates/avocet-codegen-mlir/src/lower/py.rs)는 `use py` 모듈 호출·속성 읽기와 `py.eval`을 `avocet.py_call`로, `py.available`·`py.free_threaded`·`py.version`·`py.as_buffer`·`py.as_writable_buffer`·`py.to_dlpack`·`py.from_dlpack`·`py.dlpack_to_list`와 `py.Object`·`PyError` 메서드를 `avocet.py_runtime`으로 하강한다. 지역 변수 `py`가 내장 이름 공간을 가리는 경우는 일반 메서드 호출을 유지한다. [`llvm_lower.rs`](../../../crates/avocet-codegen-mlir/src/llvm_lower.rs)는 Cranelift와 같은 `avocet_py_*` 런타임 ABI(`avocet_py_arg`, `avocet_py_call`, `avocet_py_as_buffer`, `avocet_py_as_writable_buffer`, `avocet_py_getattr`, `avocet_py_convert`, `avocet_py_len`, `avocet_py_*dlpack*`, `avocet_py_err_*`)를 직접 호출하며, `py.Object`와 `PyError`는 공통 `ReleasePlan`의 `avocet_py_object_drop`·`avocet_py_error_drop`으로 해제한다. 좁은 정수와 `u64` 인자·반환은 두 네이티브 백엔드가 같은 `PY_KIND_*` 규칙을 따르며 범위 초과는 `OverflowError`로 전달한다. [FFI 설계](../runtime/ffi.md#python) · [백엔드 회귀](../../../crates/avocet-cli/tests/ffi_llvm_python_e2e.rs) · [검증 기록](../../hotfix/completed/2026-12-26-llvm-python-ffi-bridge.md)

## Testing and Verification

Week 93–97 테스트(`crates/avocet-cli/tests/week9*_llvm_*.rs`)가 타입과 연산별로 Debug와 출력을 비교하고 엄격 할당 감사를 실행한다. CI는 세 플랫폼에서 `AVOCET_TEST_REQUIRE_LLVM=1`로 LLVM 사용을 강제한다. [`llvm_noalias_and_release_tests.rs`](../../../crates/avocet-codegen-mlir/tests/llvm_noalias_and_release_tests.rs)의 `list_header_and_element_accesses_carry_distinct_tbaa_tags`는 리스트 헤더와 원소 접근이 각자의 TBAA 태그만 받고 메타데이터 노드가 있는지 확인한다. Nightly ASAN·LSan 감사([`verify-map-asan.py`](../../../tools/verify-map-asan.py))는 `map_narrow_json.avo`·`map_projections_contracts.avo`·`remediation_r4_async_poll.avo`·`remediation_r4_threads.avo`를 포함한 38개 LLVM 픽스처(Cranelift canary 40개, 혼합 4개, `Pool<Msg>` 1M 회 성장 0 KiB)에서 0오류·0누수를 검증한다.

## Implementation Status

`tests/ui/pass`의 실행 픽스처 8개 전체(`remediation_r4_async_poll`·`remediation_r4_threads` 포함, 폴백 0건)를 엄격한 `--release`에서 LLVM이 100% 컴파일한다. 스칼라, 문자열(메서드·형식화 포함), 컬렉션, 레코드, enum, 옵션, `Result`, 맵(계약식 `.len`·빌린 투영 포함), 함수 값, 풀, 계약, `std.fs`/`path`/`time`/`env`/`io`/`json`/`net`/`http`/`process`/`db` 등 시스템 모듈, C FFI, Python FFI(`use py`, `py.*`, `py.Object`, `PyError`), `async` 코루틴과 `task.scope` 구조적 동시성을 지원한다.

## Known Limitations

`tests/ui/pass` 실행 픽스처의 LLVM 폴백은 0건이다([`llvm_pools_and_maps_e2e.rs`](../../../crates/avocet-cli/tests/llvm_pools_and_maps_e2e.rs)가 이를 고정한다). 아래 특수 구문이 포함된 함수는 기본 `--release`에서 실패(종료 코드 2)하며 `--allow-cranelift-fallback` 지정 시 Cranelift로 컴파일된다.

- 비동기 함수의 `ffi.addr_of`

`std.par` 커널에서 재귀 함수와 힙 할당은 `E5010`, 캡처한 변수의 변경과 클로저의 `return`은 `E4017`로 `check`에서 진단한다. 새로 지원한 부동소수점 `min`·`max`, `clamp`, 전개된 사용자 함수 커널의 GPU 오프로드는 아직 지원하지 않으며 CPU에서 실행한다. WASM의 `std.par`는 [공통 MIR 반복문](wasm.md#stdpar-실행-경로)으로 실행한다. Python FFI는 WASM에서 `E4017`로 진단한다.

## Related Documents

[ABI 하강](abi-lowering.md) · [Cranelift](cranelift.md) · [백엔드 일치 기준](../../quality/backend-parity.md) · [성능 목표](../../quality/performance-targets.md)
