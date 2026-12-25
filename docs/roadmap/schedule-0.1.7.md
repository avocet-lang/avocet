# 0.1.7 주간 일정 — WASM·LLVM 지원과 LANG-6 구조적 동등 비교

## Objective

[RFC-0019](../rfcs/0019-structural-value-comparison.md)의 구조적 동등 비교(LANG-6)를 모든 backend에서 완성하고 소유권·성능 완료 조건을 검증한다. 같은 patch의 WASM-1·TOOL-4·LLVM-1은 주차를 아직 배정하지 않았다. patch 범위와 완료 조건은 [0.1 마일스톤](milestone-0.1.md#017--wasm과-llvm-지원)에 둔다. 같은 LANG-6의 선언 Attribute는 [0.1.4-w8](schedule-0.1.4.md#014-w8--lang-6-컴파일-타임-attribute)에서 완료했다.

## Related Documents

- [0.1 마일스톤](milestone-0.1.md) · [RFC-0019](../rfcs/0019-structural-value-comparison.md) · [RFC-0023](../rfcs/0023-pool-id-identity-stability-and-generation-exhaustion.md) · [ADR-0021](../adr/0021-structural-value-equality.md) · [ADR-0024](../adr/0024-structural-equality-functions.md)
- [구조적 동등 비교 lowering 설계](../design/frontend/structural-equality-lowering.md) · [ValueEqPlan 설계](../design/mir/value-equality-plan.md) · [Perceus](../design/memory/perceus.md)
- [메모리 안전성](../quality/memory-safety.md) · [백엔드 일치](../quality/backend-parity.md) · [성능 목표](../quality/performance-targets.md)
- [릴리스 기준](../quality/release-criteria.md)과 [릴리스 절차](../guides/contributing/release-process.md)

## Tasks

LANG-6 작업은 0.1.4-w7에서 옮겼다. 완료로 표시된 항목은 이동 전에 검증한 결과다. w1의 완료 기록을 유지하고 남은 작업은 w2~w6에 나누었다. 타입별 비교를 먼저 마친 뒤 평가·소유권을 감사하고 백엔드 통합과 성능을 검증한다. 각 주차의 테스트와 남은 계측을 수행하며, 최종 통합 검증은 앞선 주차의 결과에 의존한다.

### 0.1.7-w1 — LANG-6 구조적 동등 비교

- [x] [RFC-0019](../rfcs/0019-structural-value-comparison.md)에서 Record, Tuple, Enum, List, Optional·Result와 Map의 기본 구조 비교, generic 단형화 검사 및 IEEE NaN 재귀 적용을 승인했다. [RFC-0023](../rfcs/0023-pool-id-identity-stability-and-generation-exhaustion.md)의 Pool/Id generation 소진 slot 폐기와 `E3026` 구현·경계/고갈 회귀는 [0.1.6-w2](schedule-0.1.6.md#016-w2--u64-변환-계약-확정-및-rfc-0023-poolid-generation-소진-구현)에서 완료했다. LANG-6의 소유권·성능 검증과 Pool/Id 비교·COW 행렬이 남아 있다.
- [x] **공통 계약:** concrete 타입용 `ValueEqPlan` 자료구조를 정의했다. `ScalarEq`, `SequenceEq`, `RecordEq`, `TupleEq`, `VariantEq`, `MapEq`, `IdentityEq`와 재귀 타입을 닫는 plan 참조, 비교 속성 및 RFC-0019의 증명 상태를 구현했다. 재귀 generic Record·Enum·Map 및 unsupported payload 검증은 [`value_eq_plan_tests.rs`](../../crates/avocet-hir/tests/value_eq_plan_tests.rs)에서 통과한다.
- [x] **HIR 비교 요구 보존:** `==`·`!=` requirement에 연산자, 피연산자 타입, source span을 기록하고 generic 요구를 HIR 및 tree MIR까지 전달한다. generic type requirement와 `!=` 보존은 [`value_eq_plan_tests.rs`](../../crates/avocet-hir/tests/value_eq_plan_tests.rs), [`value_eq_mir_tests.rs`](../../crates/avocet-mir/tests/value_eq_mir_tests.rs)에서 검증한다.
- [x] **HIR 비교 가능성:** HIR의 plan builder와 lowering validation이 기존 백엔드 지원 범위를 재귀 판정하고, concrete unsupported payload를 source span과 구성 요소 경로를 포함한 E4001로 보고한다. 단형화된 generic type도 같은 plan validation으로 코드 생성 전에 거부한다. variant payload 경로는 [`value_eq_plan_tests.rs`](../../crates/avocet-hir/tests/value_eq_plan_tests.rs), [`value_eq_mir_tests.rs`](../../crates/avocet-mir/tests/value_eq_mir_tests.rs)에서 검증한다.
- [x] **구체화:** generic body의 비교 요구를 보존하고 단형화 때 실제 타입 인자로 concrete `ValueEqPlan`을 만든다. 지원하지 않는 인스턴스는 코드 생성 전에 거부한다. generic f64 plan과 Record 안의 function payload 거부를 [`value_eq_mir_tests.rs`](../../crates/avocet-mir/tests/value_eq_mir_tests.rs)에서 검증한다.
- [x] **MIR 전달:** concrete plan을 tree MIR 비교 node까지 전달한다. tree MIR 인라인·단형화·증분 fingerprint에서 requirement/plan을 보존한다. CFG에는 plan table이 없고 구조 비교는 비교 함수 호출이다([DESIGN-FE-003](../design/frontend/structural-equality-lowering.md)). 검증은 [`value_eq_mir_tests.rs`](../../crates/avocet-mir/tests/value_eq_mir_tests.rs)에 있다.
- [x] **비교 plan 소비:** [ADR-0024](../adr/0024-structural-equality-functions.md)대로 MIR이 concrete 타입마다 비교 함수를 생성하고, 모든 backend는 이를 일반 함수로 코드 생성한다. span-keyed plan table, plan JSON 속성과 backend별 구조 비교 emitter를 제거했다. 구조 `requires`도 같은 함수를 호출한다. [`lang6_value_eq_functions_e2e.rs`](../../crates/avocet-cli/tests/lang6_value_eq_functions_e2e.rs)는 Cranelift JIT, Debug, 실제 LLVM Release(비교 함수 fallback 0)와 WASM에서 같은 결과를 확인한다. [`incremental_value_eq_tests.rs`](../../crates/avocet-codegen-cranelift/tests/incremental_value_eq_tests.rs)는 비교 함수의 결정적 이름·객체와 증분 무효화를 확인한다.
- [x] **결함 — Cranelift의 Optional·Result payload 비교:** payload가 Record, Tuple 또는 사용자 Enum이면 Cranelift JIT와 Debug가 내용이 같은 두 값을 다르다고 판정한다. `struct P { x: i64 }`에서 `P?` 매개변수 두 개에 각각 `Some(P { x: 1 })`을 넘겨 `==`로 비교하면 `run`과 Debug 실행 파일은 `false`, LLVM Release는 `true`(정답)이며 `!=`도 반대로 나온다. `(i64, i64)?`, `C?`(`C`는 enum), `Result<P, str>`, `Result<C, str>`에서도 재현된다. payload가 `i64`·`str`·`[i64]`인 경우와 Optional로 감싸지 않은 Record·Enum 비교는 정상이다. 원인은 조사하지 않았다. 오류 없이 틀린 결과를 내므로 w7에서 먼저 처리하고, 위 형태의 `==`·`!=`를 JIT·Debug·LLVM Release에서 비교하는 회귀를 [`lang6_llvm_eq_e2e.rs`](../../crates/avocet-cli/tests/lang6_llvm_eq_e2e.rs)에 추가한다. **해결:** 원인은 plan이 없는 payload를 주소로 비교하던 Cranelift 경로였고, [ADR-0024](../adr/0024-structural-equality-functions.md)의 비교 함수로 제거했다. 회귀는 [`lang6_value_eq_functions_e2e.rs`](../../crates/avocet-cli/tests/lang6_value_eq_functions_e2e.rs)가 JIT·Debug·LLVM Release·WASM에서 확인한다. 위 다섯 형태는 `run`, Debug와 LLVM Release(13/13 함수 LLVM)에서 같은 정답을 낸다.
- [x] **`none` 비교의 LLVM lowering:** `opt == none`과 `opt != none`이 있는 함수는 결과는 맞지만 `avocet.cmp_eq` 때문에 Cranelift로 전환된다. `none` 리터럴 비교에는 `ValueEqPlan`이 없어 [`lower.rs`](../../crates/avocet-codegen-mlir/src/lower.rs)의 `avocet.value_eq_variant` 경로를 타지 않는다. 상자를 쓰는 Optional의 `none`은 널 포인터이므로 payload를 읽지 않는 널 검사로 내리는 방법을 검토한다. `AVOCET_TEST_REQUIRE_LLVM=1 cargo nextest run -p avocet-cli -E 'test(list_mutation_matches_debug_and_preserves_cow_ownership)'`이 `llvm-fns=1/1`로 통과해야 한다. 완료하면 [hotfix 계획](../hotfix/2026-12-23-equality-test-expectations.md)의 3단계와 [백로그](backlog.md)의 "옵션 `==`의 LLVM 하강" 항목도 갱신한다. `none`이 왼쪽인 비교의 E4017은 [별도 계획](../hotfix/2026-12-23-equality-operand-typing.md)에서 다룬다. **해결:** `avocet.none_eq` op가 Optional 하나를 받아 LLVM에서 널 검사(`icmp eq ptr`), WASM에서 0 word 검사로 내린다. 위 테스트는 LLVM 필수 설정에서 통과한다.

### 0.1.7-w2 — Scalar·Enum·Optional·Result 비교

- [x] **Scalar 및 기존 경로:** 기존 정수·bool·문자열·float·unit·시간 scalar와 Optional·Result·List 비교를 공통 plan 기반으로 전환한다. RFC-0022의 NaN 비반사성과 `+0.0 == -0.0`를 native/WASM 지원 경로에서 고정한다. **검증:** [`lang6_scalar_variant_eq_e2e.rs`](../../crates/avocet-cli/tests/lang6_scalar_variant_eq_e2e.rs)가 모든 비교 가능 scalar(경계값, `f32`·`f64`의 NaN과 부호 있는 0, `()`, `time.Duration` 포함)와 `str`·`[i64]`·Tuple·Record의 17개 payload 타입을 단독, Optional, Result, Enum, List, Record field 등 15개 형태에 넣어 `==`와 `!=`를 함께 확인한다. JIT, Debug, 실제 LLVM Release와 WASM의 출력이 같다.
- [x] **Enum, Optional 및 Result:** 각 레벨에서 variant를 먼저 판정하고 같은 variant에서만 활성 payload를 비교한다. 도입 전 Cranelift가 주소로 비교하던 Record payload(`Flat?`, `Result<Flat, str>`, Enum 안의 Optional Record)와 `S??`를 모든 backend에서 값으로 비교한다([`lang6_value_eq_functions_e2e.rs`](../../crates/avocet-cli/tests/lang6_value_eq_functions_e2e.rs), [`lang6_llvm_eq_e2e.rs`](../../crates/avocet-cli/tests/lang6_llvm_eq_e2e.rs)). 왼쪽 `none`과 `Result` 양쪽 피연산자 추론은 [0.1.6-w1](schedule-0.1.6.md#016-w1--긴급-정확성메모리-결함-및-동등-비교-hotfix-수정)에서 완료했다. LLVM Release의 Enum 안 Optional Record 생성은 [0.1.6-w3](schedule-0.1.6.md#016-w3--rfc-0025-승인-및-공통-releaseplan-단일화-12단계)에서 조기 해소했고, native `Id<T>` payload Enum은 [0.1.6-w5](schedule-0.1.6.md#016-w5--다중-워드-tupleenum-상자와-closure-descriptor-캡처-rfc-0025-4단계)에서 선행 해소하며, 여기서는 ownership 계측을 추가했다.
  - **소유권 계측:** 위 행렬에서 Cranelift 객체와 LLVM IR의 비교 함수가 할당·RC·COW 함수를 호출하지 않는다([`lang6_scalar_variant_eq_e2e.rs`](../../crates/avocet-cli/tests/lang6_scalar_variant_eq_e2e.rs)). 비교 1회와 1,000회의 할당·해제·COW 횟수가 같고([`ui_jit_tests.rs`](../../crates/avocet-codegen-cranelift/tests/ui_jit_tests.rs)), WASM 비교 함수에도 RC·할당 op가 없다([`wasm_wit_tests.rs`](../../crates/avocet-codegen-mlir/tests/wasm_wit_tests.rs)).
  - **행렬이 찾은 WASM 결함:** 네이티브 결과는 처음부터 맞았고, 다음 네 가지를 [`lower.rs`](../../crates/avocet-codegen-mlir/src/lower.rs)에서 고쳤다. 회귀 fixture는 [`value_eq_payload_reads.avo`](../../tests/llvm_values/value_eq_payload_reads.avo)다.
    - Enum 생성자가 heap payload를 retain하지 않아, 재사용된 메모리를 읽고 다른 두 값을 같다고 판정했다.
    - generic Record의 field를 타입 인자가 아닌 `T`로 읽어 `i64` 값이 잘리거나 비교 빌드가 실패했다.
    - 음수 `i8`·`i16` 반환값의 부호가 사라져 같은 값과 다르다고 판정했다.
    - `()`를 인자로 넘기면 빌드가 실패했다.

### 0.1.7-w3 — Record·Tuple·List 비교

- [x] **Record 및 Tuple:** 임의 중첩 Record/Tuple, List field Record와 직접 재귀 Record(`T?` field)를 비교 함수로 비교한다. 각 위치의 불일치와 padding이 있는 값을 JIT·Debug·Release·WASM에서 확인했다([`value_eq_composites.avo`](../../tests/llvm_values/value_eq_composites.avo), [`lang6_value_eq_functions_e2e.rs`](../../crates/avocet-cli/tests/lang6_value_eq_functions_e2e.rs)). 재귀 값은 반복문으로 따라가며 200,000 깊이를 Debug·Release·WASM에서 확인했다.
  - **여러 재귀 field:** work stack이 borrowed 참조를 담아 RC 변경이 없고, 비교마다 값의 크기와 무관하게 객체 하나를 할당한다([`value_eq_glue.rs`](../../crates/avocet-mir/src/value_eq_glue.rs), [`ui_jit_tests.rs`](../../crates/avocet-codegen-cranelift/tests/ui_jit_tests.rs)). 남은 할당은 [DESIGN-FE-003의 한계](../design/frontend/structural-equality-lowering.md#known-limitations)에 적었다. WASM의 `E4017` 거부도 없앴다.
- [x] **List:** 길이 뒤 index 순서로 비교하고 첫 차이에서 끝낸다. 원소는 primitive 비교, 작은 scalar aggregate의 inline 비교, 또는 원소 타입의 비교 함수로 비교하므로 `[S?]`, nested List aggregate, composite Optional/Result 원소가 모두 같은 경로다. 기존 NaN·signed zero·문자열·`List<Id<T>>`·`List<Enum>`·generic `T` 회귀는 [`lang6_llvm_eq_e2e.rs`](../../crates/avocet-cli/tests/lang6_llvm_eq_e2e.rs)에서 통과한다. 길이가 다르면 원소를 비교하지 않고, 100개 원소의 첫·중간·마지막 불일치에서 각각 1·50·100개만 비교하는 것과, 비교 1회와 1,000회의 할당·해제·COW 횟수가 같은 것을 확인했다([`ui_jit_tests.rs`](../../crates/avocet-codegen-cranelift/tests/ui_jit_tests.rs)).

### 0.1.7-w4 — Map·Pool/Id 비교

- [x] **Map:** Map 순회와 borrowed lookup만 backend primitive(Cranelift, LLVM `avocet.map_eq`)로 남기고, value는 primitive 비교 또는 value 타입의 비교 함수로 비교한다. 17개 payload 타입을 7개 Map 형태에 넣은 행렬([`lang6_scalar_variant_eq_e2e.rs`](../../crates/avocet-cli/tests/lang6_scalar_variant_eq_e2e.rs))과 key 부재·`none` 구분, 삽입 순서, 삭제, NaN·signed zero, 두-word Id, 중첩 Map, COW 공유값([`value_eq_maps.avo`](../../tests/llvm_values/value_eq_maps.avo))을 JIT·Debug·Release에서 확인했다.
  - **소유권 계측:** 비교를 늘려도 `borrowed_lookups`만 늘고 clone·drop·RC·COW·할당 횟수는 그대로다([`map_ownership_e2e.rs`](../../crates/avocet-cli/tests/map_ownership_e2e.rs), [`ui_jit_tests.rs`](../../crates/avocet-codegen-cranelift/tests/ui_jit_tests.rs)). 크기가 다르거나 key가 없으면 value를 비교하지 않는다.
  - **메모리:** 순회와 lookup은 모든 저장 정책에서 전역 할당이 0회이고 사용 메모리가 늘지 않는다([`rt_map_storage_tests.rs`](../../runtime/avocet-rt/tests/rt_map_storage_tests.rs)). 항목 100만 개인 Map 둘을 5회 비교해도 Linux x86-64의 최대 메모리는 만들기만 할 때와 0.3 MiB 안에서 같다(`{i64: i64}` 105 MiB, Record value 147 MiB, `{str: str}` 187 MiB). 시간 기준선은 w6에서 잰다.
  - **WASM 진단 결함:** 위치 없이 내부 함수 이름만 내던 WASM Map 비교 실패를 비교 위치의 `E4017`로 바꿨다([`codegen_support.rs`](../../crates/avocet-mir/src/codegen_support.rs)).
- [x] **Pool/Id:** `IdentityEq`는 RFC-0023 및 ADR-0004대로 pool identity와 slot·generation을 비교한다. 단독, Optional, Result, List, Tuple, Record, Enum과 `requires`에서 같은 handle, 다른 slot, 재사용된 slot의 generation 차이, 다른 Pool을 JIT·Debug·Release·WASM에서 확인했다([`value_eq_identities.avo`](../../tests/llvm_values/value_eq_identities.avo), [`lang6_value_eq_functions_e2e.rs`](../../crates/avocet-cli/tests/lang6_value_eq_functions_e2e.rs)).
  - **접근 가능성·COW 분기:** stale handle은 복사본과 같지만 `get`·`contains`·`set`·`remove`는 실패한다. Pool 재배치는 identity를 바꾸지 않는다. COW 분기는 복사 전 handle을 공유하고, 복사 뒤 각각 발급한 handle은 ADR-0004의 제한대로 같을 수 있다. slot 폐기와 `E3026`은 [`std_core_arena_e2e.rs`](../../crates/avocet-cli/tests/std_core_arena_e2e.rs)에서 확인한다.
  - **계약식 결함:** `Id<T>`를 비교하는 `requires`·`ensures`가 LLVM에서는 Cranelift로 전환되고 WASM에서는 빌드에 실패했다. WASM의 좁은 정수도 복합 조건에서 실패했다. [`lower.rs`](../../crates/avocet-codegen-mlir/src/lower.rs)에서 본문과 같은 비교로 하강한다.

### 0.1.7-w5 — 평가 순서 및 소유권 검증

- [x] **평가 순서:** 좌변 우선, 한 번 평가, trap 전파를 JIT·Debug·Release·WASM에서 확인했다([`value_eq_evaluation.avo`](../../tests/llvm_values/value_eq_evaluation.avo), [`lang6_value_eq_functions_e2e.rs`](../../crates/avocet-cli/tests/lang6_value_eq_functions_e2e.rs)). 규칙은 두 언어 명세에 적었다.
  - **좌변 값 결함:** 우변이 좌변의 변수를 바꾸면 모든 backend가 바뀐 값을 비교했다(`xs == grow(xs)`가 참). 비교만이 아니라 산술, 인자, 리터럴, 보간, 수신자, 범위 경계와 `match`에도 같은 결함이 있었다. CFG 생성에서 [공통으로 고쳤다](../design/mir/optimization-pipeline.md#피연산자의-값).
  - **LLVM Release 결함:** `mut [i64]`를 받은 함수가 `push`나 대입으로 리스트를 교체하면 호출자가 해제된 메모리를 읽었다. 교체하지 않음을 증명한 매개변수만 [리스트 포인터로 넘긴다](../design/codegen/llvm.md#interfaces-and-contracts). `sort_bench`의 시간은 그대로다.
- [x] **소유권·최적화 계약:** 비교 중 할당, clone, move, RC 변경과 COW 분리가 없음을 w2~w4의 계측과 변수 비교로 확인했다([`ui_jit_tests.rs`](../../crates/avocet-codegen-cranelift/tests/ui_jit_tests.rs), [`value_eq_mir_tests.rs`](../../crates/avocet-mir/tests/value_eq_mir_tests.rs)). 좌변 값을 유지하는 비용은 그 값을 변수에 먼저 담을 때와 같다.
  - 활성 payload만 읽고 padding·비활성 payload·주소로 판단하지 않는 것은 [`value_eq_payload_reads.avo`](../../tests/llvm_values/value_eq_payload_reads.avo)와 [`value_eq_composites.avo`](../../tests/llvm_values/value_eq_composites.avo)가 확인한다. 같은 객체의 NaN 비교가 거짓이므로 주소 단축과 `x == x` 상수 접기도 막는다. LLVM IR에는 `memcmp`·`bcmp`가 없다.

### 0.1.7-w6 — 백엔드 통합 및 성능 검증

- [x] **백엔드 (Linux x86-64):** 공통 plan을 Cranelift JIT(엄격 할당 감사), Cranelift Debug/AOT, 실제 LLVM Release(비교 함수 폴백 0, `memcmp`/`bcmp` 0) 및 WASM 지원 타입에서 소비한다. 의미·진단(`E4001` 6개 명령/타깃 AI-JSON 일치, WASM Map `E4017` human·AI-JSON 일치)·피연산자 평가 순서·트랩 전파와 다중 모듈 워크스페이스 일치를 [`lang6_value_eq_functions_e2e.rs`](../../crates/avocet-cli/tests/lang6_value_eq_functions_e2e.rs)(15/15), [`lang6_scalar_variant_eq_e2e.rs`](../../crates/avocet-cli/tests/lang6_scalar_variant_eq_e2e.rs)(11/11), [`lang6_llvm_eq_e2e.rs`](../../crates/avocet-cli/tests/lang6_llvm_eq_e2e.rs)(4/4)에서 확인했다.
  - **발견·수정한 LLVM 결함:** 7개 `value_eq_*.avo` 픽스처를 [`verify-map-asan.py`](../../tools/verify-map-asan.py)에 추가해 Nightly ASAN·LSan으로 검증하던 중, LLVM Release가 `mut` 힙 매개변수를 대입으로 덮어쓸 때 기존 값을 해제하지 않아 누수(`value_eq_evaluation.avo` 59건 1,685B)가 발생하는 결함을 발견했다. [`lower.rs`](../../crates/avocet-codegen-mlir/src/lower.rs)에 `mut_heap_params` 기존 값 해제를 추가해 LLVM `sanitize_address` 34/34·Cranelift canary 37/37·혼합 5/5 전 항목 0오류·0누수로 통과했다.
- [x] **통합·성능 (Linux x86-64):** [`measure_equality.py`](../../tests/benchmarks/value_equality/measure_equality.py)로 24개 구조적 동등 비교 워크로드(List 불일치 위치·COW 공유·원소 타입, Record 중첩 깊이 1/4, Enum, nested List, 단일·다중 재귀 Record 깊이 50k/200k·이진 트리 depth 16/19, Map 크기·COW·불일치·중첩)의 시간과 최대 메모리(Peak RSS)를 `0.1.6`(`45a158b`) 대비 15회 교대 측정(24/24 전 함수 100% LLVM, WASM 17개 일치·Map 7개 `E4017`)하고, [`compare_releases.py`](../../tests/benchmarks/language_features/compare_releases.py)로 기존 언어 기능 18개 입력(40/40 LLVM)의 회귀 없음을 확인했다. 전체 워크스페이스 156개 스위트 1,042건 통과와 모든 결과·폴백·미지원 범위를 [0.1.7-w6 검증 보고서](../reports/release-validation/0.1.7-w6-structural-equality.md)에 기록했다.
- [ ] **Windows (`x86_64-pc-windows-msvc`) 통합 및 성능 검증:** Windows 호스트에서 LANG-6 회귀(JIT·Debug·실제 LLVM Release·Wasmtime)와 `0.1.6` 대비 동등 비교 성능 기준선을 검증한다.
- [ ] **macOS (`aarch64-apple-darwin`) 통합 검증:** macOS 호스트 또는 원격 CI에서 LANG-6 전체 회귀와 백엔드 일치를 검증한다.
- [ ] **ARM64·RISC-V Linux (`aarch64`/`riscv64gc`) 교차 컴파일·QEMU 검증:** 원격 CI에서 구조적 동등 비교 실행 일치를 확인한다.
- [ ] **원격 CI 전체 게이트 및 배포 아카이브 스모크:** 원격 CI(`ci.yml`, `release.yml`) 전체 작업 통과와 배포 아카이브 스모크를 확인한다.
- [x] **미사용 런타임 `avocet_list_eq` 제거 승인 및 정리:** 코드 생성이 호출하지 않는 `avocet_list_eq` 함수, LLVM extern 선언과 단위 테스트를 제거했다([`core.rs`](../../runtime/avocet-rt/src/core.rs), [`llvm_lower.rs`](../../crates/avocet-codegen-mlir/src/llvm_lower.rs), [DESIGN-FE-003](../design/frontend/structural-equality-lowering.md)).

### 0.1.7-w7 — TOOL-4: `check` 타깃 지정 및 빌드 전 WASI 진단

- [x] **CLI·진단 계약:** `avocet check`에 `--target <TRIPLE>`을 추가했다([`main.rs`](../../crates/avocet-cli/src/main.rs), [`check_wasm_component`](../../crates/avocet-codegen-mlir/src/lib.rs)). 미지정 시 기존 호스트 네이티브 검사를 유지하고, `wasm32-wasip2` 지정 시 `wasm_target_diagnostics`와 전체 WASM 하강·WIT 검증(`use c`·미지원 `std.*`·미지원 구문·WIT 충돌)을 빌드 전에 human·AI-JSON `E4017`로 보고하며 산출물(`.wasm`·`.wit`)을 쓰지 않는다. 네이티브 교차 타깃은 유효성 검사(오류 시 종료 코드 2)와 `[native.<platform>]` 선택에 반영했다.
- [x] **단일 파일·워크스페이스 일치:** [`check_target_e2e.rs`](../../crates/avocet-cli/tests/check_target_e2e.rs)(6/6)에서 단일 파일·다중 패키지 워크스페이스·경고(`W4025`) 보존·span 기반 `E4017`(`build --target=wasm32-wasip2`와 코드·메시지·위치 일치)·하강/WASI/WIT/C FFI 사전 진단·네이티브 교차 타깃 `[native.<os>]` 선택을 검증했다.
- [x] **문서 동기화:** [CLI 레퍼런스](../reference/cli.md), [타깃 지원표](../reference/target-support.md), [WASM 설계](../design/codegen/wasm.md), 영문·한국어 압축 명세([`avocet-spec.md`](../spec/avocet-spec.md), [`avocet-spec.ko.md`](../spec/avocet-spec.ko.md), [`package-manifest.md`](../spec/package-manifest.md), [`package-manifest.ko.md`](../spec/package-manifest.ko.md))와 [백로그](backlog.md)를 갱신하고 `check-docs.py` 0건을 확인했다.

### 0.1.7-w8 — LLVM-1 (1단계): 잔여 동기 LLVM 하강

- [x] **동기 폴백 해소:** `avocet.rt_call`(`CORE_FNS` `CoreAbi` 공통 하강), 확장 `avocet.str_method`(`lines`/`__find`/`__is_int`/`__to_int`/`__is_float`/`__to_float`/`__fmt`), `std.time.*`·`Duration`/`Instant` 인라인/런타임 하강, `std.json.encode`/`decode`·`std.http.get_json` 스키마 하강, Map 계약 `.len`(`avocet.map_len` 및 Cranelift `jit_contracts.rs` 정합성)과 빌린 Map 투영(`avocet.map_lookup_borrowed`, `avocet_map_lookup_borrowed_v1`)을 구현해 `tests/ui/pass`의 동기 폴백 10건과 백로그 Map/JSON/Time/투영 폴백을 모두 실제 LLVM으로 옮겼다([`lower.rs`](../../crates/avocet-codegen-mlir/src/lower.rs), [`llvm_lower.rs`](../../crates/avocet-codegen-mlir/src/llvm_lower.rs), [`native_release.rs`](../../crates/avocet-codegen-mlir/src/native_release.rs)). 함께 발견한 Cranelift `eval_index`의 중첩 Map 소유 조회 누수도 수정했다([`jit.rs`](../../crates/avocet-codegen-cranelift/src/jit.rs)).
- [x] **회귀·안전성 확인:** [`week97_llvm_pools_maps_e2e.rs`](../../crates/avocet-cli/tests/week97_llvm_pools_maps_e2e.rs)의 `remaining_ui_pass_fallbacks_are_pinned_with_their_reasons`(동기 폴백 0건, 비동기 7건만 잔여), `narrow_json_maps_and_operations_match_llvm`(6/6 LLVM), `maps_store_duration_and_nested_string_lists`(3/3 LLVM), 신규 `map_contracts_borrowed_projections_and_direct_time_compile_with_llvm`([`map_projections_contracts.avo`](../../tests/llvm_values/map_projections_contracts.avo) 4/4 LLVM + `E3099`/계약 트랩), `week93`~`week97`·`map_matrix`·`map_ownership`·`storage_matrix`·`remediation_r2`·`std_json`·`std_fs_time`·`optional_time_values` 및 Nightly ASAN·LSan([`verify-map-asan.py`](../../tools/verify-map-asan.py), LLVM `sanitize_address` 36/36·Cranelift canary 38/38·혼합 4/4 0오류·0누수)를 통과했다.

### 0.1.7-w9 — LLVM-1 (2단계): `async` 코루틴 LLVM 하강 및 Release 폴백 정책

- [x] **설계·정책 결정:** [ADR-0026](../adr/0026-strict-llvm-release-policy-and-async-lowering.md)과 [LLVM 설계](../design/codegen/llvm.md)에서 `async`/`task.scope` 코루틴 프레임의 LLVM 하강 설계와 호스트 실행 파일 `--release` 기본 fail-closed 정책(LLVM 미설치·미지원 함수 시 종료 코드 2, 명시적 `--allow-cranelift-fallback` 탈출구, 비호스트 `--target`·`--emit-obj`·GPU 기존 Cranelift 경로 유지)을 확정했다.
- [x] **구현·검증:** `avocet.async_slot` 프레임 기반 코루틴 상태 기계(`__poll` + 동기 ABI 래퍼), `task.sleep_ms`/`task.scope`/`task.spawn`/`task.timeout`/`task.__await`/`task.__cancel`/`task.is_cancelled`·`ReleasePlan` 기반 `promote_atomic` LLVM 하강, 계약식 단항 실수 음수(`-273.15` 등) 하강 및 CLI fail-closed/`--allow-cranelift-fallback`/빌드 캐시 지문 분리를 구현했다([`lower.rs`](../../crates/avocet-codegen-mlir/src/lower.rs), [`llvm_lower.rs`](../../crates/avocet-codegen-mlir/src/llvm_lower.rs), [`native_release.rs`](../../crates/avocet-codegen-mlir/src/native_release.rs), [`main.rs`](../../crates/avocet-cli/src/main.rs)). `tests/ui/pass` 실행 픽스처 8개 전체 LLVM 폴백 0건(`remediation_r4_async_poll` 3/3, `remediation_r4_threads` 7/7), `remediation_r3_e2e`·`remediation_r4_e2e`·`std_net_http_e2e`·`week74_process_e2e`·`release_build_e2e`·`week93`~`week97`·`beta1`~`beta4`·전체 CLI Release 스위트 및 Nightly ASAN·LSan([`verify-map-asan.py`](../../tools/verify-map-asan.py): LLVM 38/38·Cranelift canary 40/40·혼합 4/4·`Pool<Msg>` 1M 0 KiB)을 통과했다.

### 0.1.7-w10 — WASM-1 (1단계): `?`·`defer`·전역 `const`·트레이트 메서드·문자열 메서드

- [ ] **핵심 언어 구문 하강:** `wasm32-wasip2`에서 `?` 전파, `defer`, 전역 `const` 참조, 트레이트 메서드 호출 및 문자열 메서드(`split`, `trim`, `chars`, `replace`, `lines` 등)를 구현한다.
- [ ] **네이티브 일치·`check --target` 연동:** Wasmtime 실행 결과를 네이티브(JIT·Debug·LLVM Release)와 비교하고, `check --target wasm32-wasip2`와 [타깃 지원표](../reference/target-support.md)를 갱신한다.
- 진행 중: `defer` 정리 표시자와 정수 옵션 `?`의 성공·실패 경로를 구현하고 [`defer_try.avo`](../../tests/wasm/defer_try.avo)의 LIFO 실행 및 `check --target`을 검증했다. 같은 모듈의 스칼라 전역 `const` 하강과 직접 트레이트 메서드 호출을 [`global_const_trait.avo`](../../tests/wasm/global_const_trait.avo)로, 제네릭 트레이트 호출과 제네릭 `impl`을 [`generic_trait.avo`](../../tests/wasm/generic_trait.avo)로 검증했다. `Result` 오류 상자의 동일·다른 크기 전파, 두 워드 성공값과 공유 payload의 COW를 [`result_try.avo`](../../tests/wasm/result_try.avo)에서, 두 워드 옵션 `?`를 [`option_try_multiword.avo`](../../tests/wasm/option_try_multiword.avo)에서 비교했다. 문자열 `chars`·`lines`·`split`·`trim` 계열·`replace`·검색·`slice`·`repeat`·`join`·순서 비교는 [`string_chars.avo`](../../tests/wasm/string_chars.avo)·[`string_lines.avo`](../../tests/wasm/string_lines.avo)·[`string_split.avo`](../../tests/wasm/string_split.avo)·[`string_trim.avo`](../../tests/wasm/string_trim.avo)·[`string_replace_matrix.avo`](../../tests/wasm/string_replace_matrix.avo)·[`string_search.avo`](../../tests/wasm/string_search.avo)·[`string_slice_repeat.avo`](../../tests/wasm/string_slice_repeat.avo)·[`string_join.avo`](../../tests/wasm/string_join.avo)·[`string_compare.avo`](../../tests/wasm/string_compare.avo)로 검증했다. 상수·트레이트의 나머지 경로와 나머지 문자열 메서드가 남았다.

### 0.1.7-w11 — WASM-1 (2단계): WASM 선형 메모리 Map·Map 순회·Map 동등 비교

- [ ] **설계 선행:** `wasm32-wasip2` 선형 메모리 Map 저장소(COW·`contains`/`get`/`remove`/`keys`·`for` 순회·`enumerate`·RFC-0019 Map 동등 비교)의 메모리·ABI 설계를 [WASM 설계](../design/codegen/wasm.md)에 확정한다.
- [ ] **구현·검증:** WASM Map과 Map 동등 비교를 구현하고, 기존 `E4017` 진단을 제거한 뒤 Wasmtime에서 네이티브와 같은 결과를 검증한다.

### 0.1.7-w12 — 0.1.7 통합 검증 및 릴리스 게이트

- [ ] **Linux·Windows·타 플랫폼 통합 게이트:** 전체 워크스페이스 회귀, Wasmtime 필수 검증, Nightly ASAN·LSan, `0.1.6` 대비 성능 비교, 원격 CI 및 배포 아카이브 스모크를 통과하고 `v0.1.7` 릴리스 게이트 보고서를 기록한다.

## Acceptance Criteria

- [x] LANG-6 구조적 동등 비교의 RFC-0019 Verification 항목을 각각 검증 근거와 연결한다. Linux x86-64에서 실제 LLVM 선택과 WASM 지원 범위를 fallback 없이 확인한다([0.1.7-w6 검증 보고서](../reports/release-validation/0.1.7-w6-structural-equality.md#1-rfc-0019-verification-항목별-추적-표)).
- [x] allocation/clone/RC/COW 계측, Pool/Id·COW 행렬과 Linux x86-64 성능 기준선을 보고서에 기록한다([0.1.7-w6 검증 보고서](../reports/release-validation/0.1.7-w6-structural-equality.md)).
- [x] 변경한 명세(영문·한국어)·설계·ADR·진단·타깃 지원표 및 백엔드의 일관성을 확인한다.
- [x] `python tools/check-docs.py`(0건)와 [공통 릴리스 기준](../quality/release-criteria.md)의 Linux x86-64 로컬 검증 항목을 확인한다.
- [x] 미사용 런타임 `avocet_list_eq`를 제거하고 정리한다.
- [x] `TOOL-4`(`w7`): `avocet check --target wasm32-wasip2`가 빌드 전에 WASI 미지원 기능을 진단한다([`check_target_e2e.rs`](../../crates/avocet-cli/tests/check_target_e2e.rs)).
- [x] `LLVM-1`(`w8`~`w9`): 실행 픽스처의 Cranelift 자동 전환이 0건이 되도록 남은 LLVM 하강(동기 + `async`/`task.scope` 코루틴)과 기본 fail-closed Release 정책(`--allow-cranelift-fallback`)을 검증했다([ADR-0026](../adr/0026-strict-llvm-release-policy-and-async-lowering.md), [`week97_llvm_pools_maps_e2e.rs`](../../crates/avocet-cli/tests/week97_llvm_pools_maps_e2e.rs), [`release_build_e2e.rs`](../../crates/avocet-cli/tests/release_build_e2e.rs)).
- [ ] `WASM-1`(`w10`~`w11`): `?`, `defer`, 전역 `const`, 트레이트 메서드, 문자열 메서드, 맵(Map 동등 비교 포함)이 WASM에서 네이티브와 같은 결과를 낸다.
- [ ] `w12`: Windows·macOS·ARM64/RISC-V Linux 검증과 원격 CI 전체 작업·배포 아카이브 스모크를 통과한다.

## Status

진행 중이다. LANG-6 구조적 동등 비교(`w1`~`w6`), 미사용 `avocet_list_eq` 정리, `TOOL-4`(`w7`, `avocet check --target <TRIPLE>`)와 `LLVM-1`(`w8`~`w9`, 동기·`async` 코루틴 전체 LLVM 하강, `tests/ui/pass` 폴백 0건, 호스트 Release 기본 fail-closed + `--allow-cranelift-fallback`)을 Linux x86-64에서 마쳤다([0.1.7-w6 검증 보고서](../reports/release-validation/0.1.7-w6-structural-equality.md), [`check_target_e2e.rs`](../../crates/avocet-cli/tests/check_target_e2e.rs), [ADR-0026](../adr/0026-strict-llvm-release-policy-and-async-lowering.md), [LLVM 설계](../design/codegen/llvm.md)). 남은 작업은 `w10`~`w11`(`WASM-1`) → `w12`(통합 릴리스 게이트) 순서로 진행한다.
