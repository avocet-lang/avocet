# 0.1.4 주간 작업 계획 — LANG-1, LANG-3~7

## Objective

LANG-1, LANG-3~6의 기능과 LANG-7 범용 Map 저장을 구현·검증한다. `break`·`continue`인 LANG-2는 보류하며 함수형 반복 연산은 [RFC-0017](../rfcs/0017-functional-iteration-and-early-termination.md) 검토 후 별도로 범위와 버전을 정한다. LANG-7은 특정 Optional 타입의 예외 처리가 아니라 [RFC-0008](../rfcs/0008-generic-map-value-storage.md)의 일반 계약을 구현하고 검증한다.

## Related Documents

- [0.1 마일스톤](milestone-0.1.md) · [RFC-0008](../rfcs/0008-generic-map-value-storage.md) · [ADR-0018](../adr/0018-generic-map-value-storage.md) · [Map 값 저장 설계](../design/memory/generic-map-value-storage.md) · [RFC-0017](../rfcs/0017-functional-iteration-and-early-termination.md) · [RFC-0018](../rfcs/0018-common-iteration-design.md) · [ADR-0019](../adr/0019-common-iteration-semantics.md) · [RFC-0021](../rfcs/0021-memory-exhaustion-optimization-policy.md) · [IterationPlan 설계](../design/mir/iteration-plan.md) · [RFC-0019](../rfcs/0019-structural-value-comparison.md) · [ValueEqPlan 설계](../design/mir/value-equality-plan.md) · [RFC-0020](../rfcs/0020-language-attributes.md) · [ADR-0017](../adr/0017-defer-lang-2-until-iteration-rfc-review.md) · [ADR-0020](../adr/0020-language-attributes.md)
- [공통 Value Layout](../design/memory/value-layout.md) · [값 표현](../design/codegen/value-representation.md) · [ABI 하강](../design/codegen/abi-lowering.md) · [Perceus](../design/memory/perceus.md)
- [RFC-0022 — 통합 수치 연산과 산술 의미론](../rfcs/0022-unified-numeric-operations-and-arithmetic-semantics.md)
- [메모리 안전성](../quality/memory-safety.md) · [백엔드 일치](../quality/backend-parity.md) · [릴리스 기준](../quality/release-criteria.md)

## Tasks

주차별 계획은 LANG-1, LANG-3~7을 위한 제안 일정이다. LANG-2는 RFC-0017 검토가 끝날 때까지 구현하지 않는다. LANG-7은 승인된 RFC-0008과 현행 Map 값 저장 설계를 기준으로 구현한다. v1 논리 ABI는 결정되었고 플랫폼 호출 규약과 런타임 등록은 그 계약에 맞춰 검증한다. 모든 기능은 착수 시점에 공개 범위와 완료 근거를 확인하고, 아래에서 미정으로 표시한 의미론은 구현 전에 확정한다.

### 0.1.4-w1 — 공통 기준선과 승인된 RFC-0008

- [x] [RFC-0008](../rfcs/0008-generic-map-value-storage.md)을 승인하고 [ADR-0018](../adr/0018-generic-map-value-storage.md)과 [현행 설계](../design/memory/generic-map-value-storage.md)에 결정과 계약을 반영했다. 공개 지원 범위 명세는 구현 검증 후 갱신한다.
- [x] LANG-1·LANG-3~6의 현재 지원 범위, 관련 회귀 및 백엔드 근거, 기존 성능 기준선을 조사했다. 결과는 아래 w1 기준선에 기록한다.
- [x] 공통 반복 의미론을 [RFC-0018](../rfcs/0018-common-iteration-design.md)에서 확정하고 [ADR-0019](../adr/0019-common-iteration-semantics.md) 및 [IterationPlan 현행 설계](../design/mir/iteration-plan.md)에 반영했다. 기본 Map iteration은 snapshot 대상마다 한 번 방문하며 order는 미정이다. 이 결정은 0.1.4 LANG-1 Map iteration과 LANG-5 Range/`enumerate` 범위를 고정한다. 공통 메모리 자원 고갈 최적화 정책은 Draft인 [RFC-0021](../rfcs/0021-memory-exhaustion-optimization-policy.md)에서 제안한다.
- [x] 구조적 비교의 지원 타입·Map equality·generic 단형화 검사·identity 경계는 [RFC-0019](../rfcs/0019-structural-value-comparison.md)에서 승인했다. Pool/Id generation 순환 충돌은 [RFC-0023](../rfcs/0023-pool-id-identity-stability-and-generation-exhaustion.md)에서 slot retirement와 `E3026` 계약으로 승인했고 ADR, 영문·한국어 명세, 설계와 지원표에 반영했다. LANG-3 리스트 변경 결과와 LANG-4 연산 의미 및 Attribute 관계는 각각 해당 작업 검토와 [RFC-0020](../rfcs/0020-language-attributes.md)에 따른다.

### w1 기준선 조사

| 작업 | 현재 지원 및 회귀 근거 | 백엔드·성능 기준선 |
| --- | --- | --- |
| LANG-1 Map | 현재 공개 계약은 `len`, 인덱스 조회와 대입이다. 없는 키 조회는 `E3099` 트랩이다. Map `for`는 파싱되지만 네이티브 코드 생성이 `E4017`로 거부한다. [Map 회귀](../reports/benchmarks/0.1.3-w5-llvm-map-reads.md)와 [`week97_llvm_pools_maps_e2e.rs`](../../crates/avocet-cli/tests/week97_llvm_pools_maps_e2e.rs)는 스칼라·문자열 키의 조회, 중첩 Map/COW, JIT·Debug·LLVM Release를 다룬다. [`remediation_r1_e2e.rs`](../../crates/avocet-cli/tests/remediation_r1_e2e.rs)는 Map 순회 진단을 검사한다. | 0.1.3-w5 기준 15회 중앙값(ms): LLVM 2/2에서 정수 키 100k 25.50, 1m 283.70; 문자열 키 50k 48.05, 500k 527.09. Map은 타깃 지원표상 네이티브 값 제한 지원, WASM 미지원이다. 순회·포함·안전 조회·삭제·키 목록의 기존 성능 기준선은 없다. |
| LANG-3 리스트 변경 | 현재 명세의 리스트 API에는 `pop`, `insert`, `remove`, `clear`가 없다. 기존 통합은 [`alpha3_col_01_list_basic.avo`](../../tests/ui/pass/alpha3_col_01_list_basic.avo) 등 기본 리스트 픽스처와 `week97` LLVM 리스트·Map 회귀다. 이전 지원 조사에서는 미지원 호출이 `E4008`이었다([0.1.1 기능 검토](../reports/benchmarks/v0.1.1-language-feature-performance-review.md)). | 기존 리스트 `map`·`filter`·`fold`는 JIT/Debug 및 LLVM 경로의 회귀·벤치마크가 있다. 0.1.3 비교 데이터의 `list_map_filter_fold` 중앙값은 1m 25.127ms, 10m 186.549ms다. 새 변경 메서드의 개별 기준선은 없다. 리스트는 네이티브와 WASM에서 지원되지만 새 메서드의 WASM 지원 근거는 없다. |
| LANG-4 수학 기능 | 정수 산술은 [COR-6 회귀](../../crates/avocet-cli/tests/cor6_integer_e2e.rs), 부동소수점과 우선순위는 [`float_f32_arithmetic.avo`](../../tests/ui/pass/float_f32_arithmetic.avo), [`float_f64_arithmetic.avo`](../../tests/ui/pass/float_f64_arithmetic.avo), [`arithmetic_precedence.avo`](../../tests/ui/pass/arithmetic_precedence.avo)에서 다룬다. 현 명세는 `abs`, `min`, `max`, `clamp`, float `to_fixed`를 제공하지만 신규 수학 함수/비트 연산 목록은 없다. | 기존 반복 산술은 [`numeric_loop`](../reports/benchmarks/0.1.3-w1-performance-baseline.md)와 0.1.3 성능 데이터에 있다. 신규 함수·시프트별 기준선은 없다. 기존 정수 계약은 JIT·Debug·LLVM·WASM 검증 기록을 갖지만 신규 연산 타깃 범위는 미정이다. |
| LANG-5 범위·`enumerate` | 현 문법 예시는 리스트 `for`와 `while`이다. 정수 범위 구문과 리스트 `enumerate`는 공개 API에 없으며 대응 회귀도 찾지 못했다. 리스트 순회 회귀는 LANG-3과 같은 픽스처가 사용된다. | 일반 정수 반복은 `numeric_loop`로 측정하지만 범위 생성·`enumerate` 전용 측정은 없다. WASM의 리스트 및 정수 실행은 지원되나 신규 범위 하강의 검증 근거는 없다. |
| LANG-6 비교·Attribute | [`structural_eq_conditions.avo`](../../tests/ui/pass/structural_eq_conditions.avo)는 문자열·리스트·Optional·Result 비교를 검사하고 [`remediation_r1_e2e.rs`](../../crates/avocet-cli/tests/remediation_r1_e2e.rs)는 `check`와 `test`를 실행한다. 현재 native lowering helper는 Optional·Result·List에 구조적 비교를 적용한다. 명세에 레코드·튜플·enum·Map 비교 지원 표는 없다. 공개 Avocet 명세와 파서에서 컴파일 타임 Attribute 구문/후보를 찾지 못했다. | 비교 기능 전용 성능 기준선은 없다. 현재 비교 회귀는 Cranelift JIT 중심이며 신규 복합 비교의 LLVM/WASM 근거는 없다. Attribute는 후보 의미와 타깃이 정해지지 않아 측정·회귀 기준도 없다. |

### 0.1.4-w2 — LANG-7 공통 값 계약과 런타임

- [x] 승인된 공통 descriptor와 typed clone/move/drop 계약을 구현하고, 정확한 native C ABI와 런타임 등록 방식을 확정한 뒤 기존 Map ABI 호출자를 이관한다. 스칼라, 참조 값, 다중 워드 및 중첩 값의 저장, 이동, 조회, 교체, 복사와 해제를 런타임 단위 테스트로 검증한다.
- [x] 기존 JSON과 스칼라 맵 기능을 유지하고, 맵 값마다 추가 힙 박싱이 발생하지 않는지 확인한다. 런타임 ABI 및 캐시 호환성 검사를 추가한다.

### 0.1.4-w3 — LANG-1 Map API와 LANG-7 Cranelift 연결

- [x] Map의 포함 확인 `contains(key) -> bool`, 안전 조회 `get(key) -> V?`, 삭제 `remove(key) -> V?`, 키 목록 `keys() -> [K]`를 Cranelift JIT/Debug/AOT 경로에 연결한다.
- [x] HIR/MIR 지원 판정과 CFG 소유권 처리, Cranelift JIT/AOT Map 초기화·조회·변경·COW·정리를 공통 값 계약에 연결한다. `Option<str>`, `Option<Record>`, 중첩 Map의 실제 조회·변경·삭제와 스냅샷 COW를 strict allocation audit 및 Debug/Release 실행으로 확인한다. 근거는 [`map_reads.avo`](../../tests/llvm_values/map_reads.avo)와 [`week97_llvm_pools_maps_e2e.rs`](../../crates/avocet-cli/tests/week97_llvm_pools_maps_e2e.rs)다.
- [x] compiler-generated descriptor로 `Id<T>`·`Id<T>?`의 직접 128비트 inline Map 저장·조회·변경·삭제를 연결했다. `map_reads.avo`의 strict allocation audit와 Debug/Release 실행에서 조회·삭제·스냅샷 COW를 확인한다.
- [ ] 큰 정렬 타입의 compiler lowering 검증은 해당 타입을 직접 표현하는 소스 언어 기능이 생길 때 수행한다. 런타임 ABI의 큰 정렬·ZST descriptor 테스트는 통과했다.

### 0.1.4-w4 — LANG-1 순회와 LANG-3 리스트 변경

- [x] 승인된 RFC-0018에 따라 native Map 기본 순회를 구현하고 snapshot/COW, snapshot의 각 entry를 정확히 한 번 방문, unordered 방문 의미와 source-expression diagnostic span을 명세·구현한다. 정렬 순서가 필요한 연산은 명시적 sorted traversal을 사용한다. JIT·Debug·실제 LLVM Release와 fallback 선택을 검증한다. Map iteration WASM 지원은 WASM-1 범위로 남기고 정확히 진단한다.
- [x] 리스트 `pop`, `insert`, `remove`, `clear`를 Cranelift JIT, Cranelift Debug/AOT와 실제 LLVM Release lowering에 연결한다. `pop`/`remove`는 `Option`을 반환하고 범위 밖 `remove`는 `none`을 반환한다. `insert`는 `0..=len` 범위를 허용하고 그 밖에서는 trap을 발생시킨다. `clear`는 unit을 반환하고 요소별 typed drop을 수행한다. WASM 구현은 이 주차의 범위 밖이다.
- [x] 정상·경계·실패, COW/소유권 및 Cranelift와 실제 LLVM Release의 일치 회귀를 추가하고 실행했다. [`list_mutation.avo`](../../tests/llvm_values/list_mutation.avo)와 [`week97_llvm_pools_maps_e2e.rs`](../../crates/avocet-cli/tests/week97_llvm_pools_maps_e2e.rs)는 strict JIT allocation audit, List `pop`/`insert`/`remove`/`clear`의 경계·COW·소유권과 범위 밖 `insert`의 `E3023` trap을 Debug 및 실제 LLVM Release에서 확인한다. 같은 E2E의 Map fixtures는 snapshot/COW·source 단일 평가·unordered entry 종류와 WASM iterable-expression 진단을 확인한다.

### 0.1.4-w5 — LANG-4 수학 연산과 메서드

- [x] [RFC-0022](../rfcs/0022-unified-numeric-operations-and-arithmetic-semantics.md)을 승인해 수치 연산의 타입, 우선순위, 정수 경계, 시프트 및 부동소수점 특수값 계약을 확정했다.
- [x] RFC-0022 전체 설계와 w5 구현 범위를 구분해 기존 수치 연산·메서드와 bitwise/shift를 구현하고, 영문·한국어 명세와 진단을 계약에 맞춘다.
- [x] 정수 폭과 부동소수점 타입, 경계값, 잘못된 시프트·clamp 경계를 포함한 회귀를 JIT·Debug·실제 LLVM Release에서 실행하고 결과를 비교한다. WASM 실행은 w5에서 제외하고 w10 릴리스 게이트에서 검증한다. 성능 결과와 미통과 항목은 [W5 성능 보고서](../reports/benchmarks/0.1.4-w5-numeric-performance.md)에 기록한다.
- [x] `numeric_loop`와 대표 정수·부동소수점 workload를 각 백엔드에서 기준/후보 15회 interleaved 측정했다. 두 workload 모두 JIT·Debug·실제 LLVM Release에서 회귀 5% 이내이며 결과와 IR 비교는 [W5 성능 보고서](../reports/benchmarks/0.1.4-w5-numeric-performance.md)에 기록했다.

### 0.1.4-w6 — LANG-5 범위 반복과 `enumerate`

- [x] Half-open `start..end [by step]` Range를 cursor loop로 구현했다. 오름·내림·역방향·빈 범위, 8개 정수 폭과 signed/unsigned 경계 예제를 JIT, Debug 및 실제 LLVM Release에서 검증했다([`range_iteration.avo`](../../tests/llvm_values/range_iteration.avo), [`week97_llvm_pools_maps_e2e.rs`](../../crates/avocet-cli/tests/week97_llvm_pools_maps_e2e.rs)).
- [x] 정적 zero step 진단, 동적 zero step trap, 단일 평가 순서와 async suspension 뒤 endpoint 사용을 회귀로 검증했다. Map/List COW source와 generic range endpoint도 현재 회귀에 포함한다.
- [x] Range가 다음 step이 타입 경계를 넘을 수 있는 signed/unsigned 상한·하한에서 endpoint 밖 덧셈을 피하는지 검증했다. `i8`, `u8`, `i64::MIN` step과 기존 `i64`/`u64` 상한 사례가 JIT, Debug 및 실제 LLVM Release 회귀에 포함된다([`range_iteration.avo`](../../tests/llvm_values/range_iteration.avo)).
- [x] 0-based `i64` index의 eager `enumerate()`를 List, `str.chars()`, Range 및 native Map에 연결하고 기존 eager adapter와 조합한다. 빈·한 원소, index 순서, List/Map COW, `map`/`sum` 조합과 JIT strict allocation audit, Debug 및 실제 LLVM Release를 검증했다([`range_iteration.avo`](../../tests/llvm_values/range_iteration.avo), [`iteration.avo`](../../tests/benchmarks/language_features/iteration.avo)).
- [x] Nested List/Range `enumerate()`, `return`·`?` 조기 종료, COW 결과와 item 소유권 경로를 strict allocation audit, Debug 및 실제 LLVM Release에서 검증했다([`range_iteration.avo`](../../tests/llvm_values/range_iteration.avo)). Async cancellation 중 enumerate source가 살아 있는 loop body와 LIFO defer 정리를 Cranelift JIT/AOT에서 확인했다([`remediation_r4_e2e.rs`](../../crates/avocet-cli/tests/remediation_r4_e2e.rs)).
- [x] `enumerate()` index 증가가 checked `i64` arithmetic으로 lowering되는지 LLVM IR에서 확인했다([`enumerate_index_advance_uses_checked_i64_arithmetic`](../../crates/avocet-cli/tests/week97_llvm_pools_maps_e2e.rs)). 경계 trap은 공통 checked integer lowering을 따르며 `i64` overflow의 `E3021` 계약은 [COR-6 회귀](../../crates/avocet-cli/tests/cor6_integer_e2e.rs)에서 검증한다. `i64::MAX` 크기의 source를 직접 materialize하는 검증은 현실적인 메모리 한계 때문에 수행하지 않았다.
- [x] HIR/MIR 공통 typed plan에 source, item type, 순서 및 접근 정보를 연결했다. staged 구현 대비 paired LLVM Release workload는 +0.18%였고 checksum과 최대 RSS(28,712 KiB)가 같았다([W6 성능 보고서](../reports/benchmarks/0.1.4-w6-iteration-baseline.md)).
- [x] Source Effect Summary에 side effects, traps, evaluation order, termination, ownership 및 item dependency 축을 추가하고 각 축에 `Known`/`Unknown` 상태를 둔다. 아직 증명하지 않은 사용자 표현식 효과와 소유권 사실은 `Unknown`으로 보존한다([IterationPlan 설계](../design/mir/iteration-plan.md)).
- [x] 반복 source 평가 1회, Range start/end/step 순서와 유한 종료성의 최소 Known 사실을 HIR plan 생성에서 기록하고 MIR까지 전달한다. HIR unit tests가 Known/Unknown 분류를 고정한다.
- [x] 양쪽 plan의 pure fusion eligibility를 summary로 검사한다. Unknown, 가능한 부작용, trap, 불명확한 순서·종료·ownership·dependency는 gate를 닫으며 unit tests가 Unknown/trap 거부를 고정한다.
- [x] W6 관련 full regression을 다시 실행했다. week97 LLVM/Cranelift/JIT E2E 25개, async cancellation cleanup, WASM Range/List enumerate 실행 및 HIR unit tests가 통과했다.
- [x] `map`/`filter`/`count`/`fold` loop의 adapter별 closure Effect Summary와 composable graph를 HIR/MIR에 연결했다. MIR CFG lowering은 graph gate가 순수·무trap으로 증명한 same-type identity `map`만 원본 source로 제거하며 Unknown closure가 있는 조합은 eager 경로에 둔다([IterationPlan 설계](../design/mir/iteration-plan.md#plan-model), [`iteration_adapter_tests.rs`](../../crates/avocet-mir/tests/iteration_adapter_tests.rs)). 일반 adapter fusion은 범위 밖이다.
- [x] Workload 크기별 측정 및 전체 성능 게이트를 완료했다. 기존 List/Fold 회귀는 1M +0.46%, 10M +0.62%, 동등 workload의 while/Range 비교는 +1.24%와 -0.38%다. 크기별 Range/List/Map 반복은 실제 LLVM Release에서 15회씩 측정했다. 직접 Range/List 순회 allocation delta는 0이고 Strict Allocation Audit와 지원 WASM 회귀가 통과했다([W6 성능 게이트 보고서](../reports/benchmarks/0.1.4-w6-iteration-baseline.md)). Adapter/closure별 Effect Summary와 composable graph 통합은 별도 항목으로 남아 LANG-5 전체 완료 조건은 아직 충족하지 않았다.

### 0.1.4-w7 — LANG-6 구조적 동등 비교

- [x] [RFC-0019](../rfcs/0019-structural-value-comparison.md)에서 Record, Tuple, Enum, List, Optional·Result와 Map의 기본 구조 비교, generic 단형화 검사 및 IEEE NaN 재귀 적용을 승인했다. [RFC-0023](../rfcs/0023-pool-id-identity-stability-and-generation-exhaustion.md)는 Pool/Id generation 소진 slot 폐기와 `E3026` 공개 계약을 승인했다. 구현·회귀·성능 검증은 남아 있다.
- [x] **공통 계약:** concrete 타입용 `ValueEqPlan` 자료구조를 정의했다. `ScalarEq`, `SequenceEq`, `RecordEq`, `TupleEq`, `VariantEq`, `MapEq`, `IdentityEq`와 재귀 타입을 닫는 plan 참조, 비교 속성 및 RFC-0019의 증명 상태를 구현했다. 재귀 generic Record·Enum·Map 및 unsupported payload 검증은 [`value_eq_plan_tests.rs`](../../crates/avocet-hir/tests/value_eq_plan_tests.rs)에서 통과한다.
- [x] **HIR 비교 요구 보존:** `==`·`!=` requirement에 연산자, 피연산자 타입, source span을 기록하고 generic 요구를 HIR 및 tree MIR까지 전달한다. generic type requirement와 `!=` 보존은 [`value_eq_plan_tests.rs`](../../crates/avocet-hir/tests/value_eq_plan_tests.rs), [`value_eq_mir_tests.rs`](../../crates/avocet-mir/tests/value_eq_mir_tests.rs)에서 검증한다.
- [x] **HIR 비교 가능성:** HIR의 plan builder와 lowering validation이 기존 백엔드 지원 범위를 재귀 판정하고, concrete unsupported payload를 source span과 구성 요소 경로를 포함한 E4001로 보고한다. 단형화된 generic type도 같은 plan validation으로 코드 생성 전에 거부한다. variant payload 경로는 [`value_eq_plan_tests.rs`](../../crates/avocet-hir/tests/value_eq_plan_tests.rs), [`value_eq_mir_tests.rs`](../../crates/avocet-mir/tests/value_eq_mir_tests.rs)에서 검증한다.
- [x] **구체화:** generic body의 비교 요구를 보존하고 단형화 때 실제 타입 인자로 concrete `ValueEqPlan`을 만든다. 지원하지 않는 인스턴스는 코드 생성 전에 거부한다. generic f64 plan과 Record 안의 function payload 거부를 [`value_eq_mir_tests.rs`](../../crates/avocet-mir/tests/value_eq_mir_tests.rs)에서 검증한다.
- [x] **MIR 전달:** concrete plan을 tree MIR 및 CFG body의 span-keyed plan table로 전달한다. tree MIR 인라인·단형화·증분 fingerprint에서 requirement/plan을 보존한다. 단형화 후 CFG plan 보존을 [`value_eq_mir_tests.rs`](../../crates/avocet-mir/tests/value_eq_mir_tests.rs)에서 검증한다.
- [ ] **비교 plan 소비:** Cranelift CFG가 `ScalarEq` root type을 scalar 비교 분기에 사용하고, LLVM Release가 flat List의 `SequenceEq` plan을 `avocet_list_eq` 호출로 소비한다. 실제 LLVM 선택, NaN·signed zero, List `==`·`!=` 및 Debug parity를 [`lang6_llvm_eq_e2e.rs`](../../crates/avocet-cli/tests/lang6_llvm_eq_e2e.rs)에서 검증한다. Cranelift와 WASM의 기존 복합 plan 전달 회귀는 각각 `value_eq_mir_tests.rs`와 `wasm_wit_tests.rs`에 있다. 모든 backend와 비교 형태의 공통 plan 소비는 아직 구현해야 한다.
- [ ] **Scalar 및 기존 경로:** 기존 정수·bool·문자열·float·unit·시간 scalar와 Optional·Result·List 비교를 공통 plan 기반으로 전환한다. RFC-0022의 NaN 비반사성과 `+0.0 == -0.0`를 native/WASM 지원 경로에서 고정한다.
- [ ] **Record 및 Tuple:** nonrecursive 중첩 Record/Tuple까지 scalar leaf plan을 Cranelift, 실제 LLVM Release 및 WASM lowering에 연결했다. [`lang6_llvm_eq_e2e.rs`](../../crates/avocet-cli/tests/lang6_llvm_eq_e2e.rs)는 중첩 값, `==`·`!=`, Debug parity와 LLVM 전체 함수 선택을 확인하고 [`wasm_wit_tests.rs`](../../crates/avocet-codegen-mlir/tests/wasm_wit_tests.rs)는 plan 소비와 WASM binary lowering을 확인한다. generic nested type, recursive type, 복합 필드·padding 경계와 WASM 실행 parity는 남아 있다.
- [ ] **Enum, Optional 및 Result:** LLVM Release와 Cranelift JIT가 Optional/Result scalar payload와 서로 중첩된 Optional·Result payload의 `ValueEqPlan`을 소비한다. 각 레벨에서 null/tag 차이를 먼저 판정하고 같은 variant에서만 활성 payload를 읽는다. NaN·signed zero, payload 유무, Result variant 차이, `==`·`!=` 및 Debug parity를 [`lang6_llvm_eq_e2e.rs`](../../crates/avocet-cli/tests/lang6_llvm_eq_e2e.rs)에서 실제 LLVM 전체 함수 선택과 함께 검증한다. 사용자 Enum의 unit·scalar·다중 scalar·List payload, Record payload와 중첩 Enum payload도 plan 기반으로 비교한다. 사용자 Enum Tuple payload의 실행, WASM enum lowering, ownership 계측과 전체 백엔드 parity는 남아 있다.
- [ ] **List:** 길이와 index 순서로 재귀 비교하고 첫 차이에서 끝낸다. flat List의 scalar·string·Optional-scalar·Result-scalar 원소와 scalar·string leaf nested List 비교는 Cranelift JIT 및 실제 LLVM Release에서 `ValueEqPlan`의 nested depth/leaf kind를 runtime helper에 전달하며, concrete 및 generic `T`의 `f64`·`str` 단형화, signed zero·NaN·문자열 내용·중첩 원소 길이 차이를 회귀로 확인한다. `List<Id<T>>`는 두 identity word를 비교하고 Cranelift JIT/LLVM Release parity를 확인한다. `List<Record>`와 `List<Tuple>`의 scalar/string leaf field plan을 Cranelift JIT 반복문과 LLVM Release index loop로 연결하고, generic `T`의 Record/Tuple 단형화, `==`·`!=`, 실제 LLVM 전체 함수 선택과 Debug parity를 [`lang6_llvm_eq_e2e.rs`](../../crates/avocet-cli/tests/lang6_llvm_eq_e2e.rs)에서 확인한다. `List<Enum>`도 composite-list plan consumer에서 tag를 먼저 비교하고 같은 variant의 활성 payload만 비교한다. concrete Enum과 generic `T`의 Enum 단형화를 포함해 Cranelift JIT와 실제 LLVM Release에서 같은 원소 및 다른 variant를 검증한다([`lang6_llvm_eq_e2e.rs`](../../crates/avocet-cli/tests/lang6_llvm_eq_e2e.rs), [`value_eq_plan_tests.rs`](../../crates/avocet-hir/tests/value_eq_plan_tests.rs)). 사용자 Enum payload의 nested scalar·string List도 Cranelift ownership scanner가 nested list drop을 유지하고 Cranelift JIT 및 LLVM Release 결과를 비교한다. nested List aggregate, composite Optional/Result List 원소, WASM nested List, early-exit·소유권 계측과 성능 측정은 남아 있다.
- [ ] **Map:** scalar, `Optional<str>` 및 scalar/string List value Map equality를 Cranelift JIT 및 실제 LLVM Release에 plan 기반으로 연결했다. 양쪽 길이 검사 뒤 caller-stack의 iterator state로 한쪽을 빌려 순회하고, `i64`·`bool`·`str` key를 다른 Map에서 borrowed lookup하며 key 부재와 `none`을 분리한다. 다른 삽입 순서, 같은/다른 값, `==`·`!=`, NaN 비동등성, signed zero 동등성, Optional 문자열 값 및 List value를 [`lang6_llvm_eq_e2e.rs`](../../crates/avocet-cli/tests/lang6_llvm_eq_e2e.rs)에서 backend parity로 확인한다. runtime borrowed iterator/lookup은 value clone 및 drop callback을 호출하지 않음을 [`values.rs`](../../runtime/avocet-rt/src/values.rs)에서 확인한다. 다른 Optional payload·Result·Record·Tuple·Enum·중첩 List·중첩 Map value, 별도 allocation/RC/COW 계측 및 시간/메모리 측정은 남아 있다.
- [ ] **Pool/Id:** `IdentityEq`가 RFC-0023 및 ADR-0004대로 pool identity와 slot/generation 논리 handle identity를 비교하는지 검증한다. direct `Id` 및 `List<Id>`의 Cranelift JIT/LLVM parity에서 같은 handle, 다른 slot, 제거 후 재사용된 slot의 generation 차이와 다른 Pool identity를 확인했다. stale handle 접근 가능성과 equality를 혼동하지 않고 COW 분기 계약을 검증하는 작업은 남아 있다.
- [ ] **백엔드:** 공통 plan을 Cranelift JIT, Cranelift Debug/AOT, 실제 LLVM Release 및 WASM 지원 타입에서 소비한다. 의미·진단·피연산자 평가 순서가 일치해야 한다. LLVM 검증은 fallback을 허용하지 않고 선택 로그로 대상 함수의 실제 LLVM 코드 생성을 확인한다. WASM 미지원 조합은 target을 명시한 compile-time diagnostic을 낸다.
- [ ] **평가·소유권·최적화 계약:** 좌변 우선, 한 번 평가, trap 전파를 확인한다. 활성 payload만 읽고 padding·비활성 payload·주소로 판단하지 않는다. 비교 중 allocation, clone, move, RC 변경과 불필요한 COW 분리가 없는지 strict audit와 별도 allocation/clone/RC/COW 계측으로 검증한다. 의미론과 반사성을 증명하지 않은 주소 단축 및 `memcmp`를 금지하는 회귀를 둔다.
- [ ] **통합·성능:** 기존 비교 workload의 성능 회귀와 Record·Tuple·Enum·nested List·Map workload의 시간 및 최대 메모리를 paired 반복 측정한다. RFC-0019 필수 회귀 전체와 Cranelift/LLVM/WASM 비교를 실행하고 결과·fallback 선택·미지원 범위를 보고서에 기록한다.
- [ ] **결함 — Cranelift의 Optional·Result payload 비교:** payload가 Record, Tuple 또는 사용자 Enum이면 Cranelift JIT와 Debug가 내용이 같은 두 값을 다르다고 판정한다. `struct P { x: i64 }`에서 `P?` 매개변수 두 개에 각각 `Some(P { x: 1 })`을 넘겨 `==`로 비교하면 `run`과 Debug 실행 파일은 `false`, LLVM Release는 `true`(정답)이며 `!=`도 반대로 나온다. `(i64, i64)?`, `C?`(`C`는 enum), `Result<P, str>`, `Result<C, str>`에서도 재현된다. payload가 `i64`·`str`·`[i64]`인 경우와 Optional로 감싸지 않은 Record·Enum 비교는 정상이다. 원인은 조사하지 않았다. 오류 없이 틀린 결과를 내므로 w7에서 먼저 처리하고, 위 형태의 `==`·`!=`를 JIT·Debug·LLVM Release에서 비교하는 회귀를 [`lang6_llvm_eq_e2e.rs`](../../crates/avocet-cli/tests/lang6_llvm_eq_e2e.rs)에 추가한다.
- [ ] **`none` 비교의 LLVM lowering:** `opt == none`과 `opt != none`이 있는 함수는 결과는 맞지만 `avocet.cmp_eq` 때문에 Cranelift로 전환된다. `none` 리터럴 비교에는 `ValueEqPlan`이 없어 [`lower.rs`](../../crates/avocet-codegen-mlir/src/lower.rs)의 `avocet.value_eq_variant` 경로를 타지 않는다. 상자를 쓰는 Optional의 `none`은 널 포인터이므로 payload를 읽지 않는 널 검사로 내리는 방법을 검토한다. `AVOCET_TEST_REQUIRE_LLVM=1 cargo nextest run -p avocet-cli -E 'test(list_mutation_matches_debug_and_preserves_cow_ownership)'`이 `llvm-fns=1/1`로 통과해야 한다. 완료하면 [hotfix 계획](../hotfix/2026-12-23-equality-test-expectations.md)의 3단계와 [백로그](backlog.md)의 "옵션 `==`의 LLVM 하강" 항목도 갱신한다. `none`이 왼쪽인 비교의 E4017은 [별도 계획](../hotfix/2026-12-23-equality-operand-typing.md)에서 다룬다.

### 0.1.4-w8 — LANG-6 컴파일 타임 Attribute

- [x] [RFC-0020](../rfcs/0020-language-attributes.md)을 승인했다. 범위는 `@inline`, `@deprecated`, `@experimental`이며 `@cfg`와 조건부 컴파일은 제외한다. 결정은 [ADR-0020](../adr/0020-language-attributes.md), 내부 구조는 [Language Attribute 설계](../design/frontend/language-attributes.md)에 있고 영문·한국어 명세와 EBNF에 반영했다.
- [x] 설계에 따라 공통 문법·검증, 세 Attribute, 진단 코드, 패키지 metadata, Formatter·LSP·MCP·`avocet doc` 연동과 캐시 무효화를 구현한다. 현황은 [설계 구현 현황](../design/frontend/language-attributes.md#implementation-status)에 있다.
  - [x] 공통 문법·Formatter, Attribute 등록표와 HIR 검증(`E4020`~`E4024`).
  - [x] `@deprecated`·`@experimental` 경고(`W4025`/`W4026`)와 경로 통합, 패키지·모듈 경계 경고, `since` 형식 검사.
  - [x] 패키지 metadata: 모듈 interface 지문에 API 상태 반영.
  - [x] `@inline`: MIR 인라인 후보 확장과 `InliningStats`, 인라이너 `return` 결함 수정, MLIR `avocet.inline_hint` → LLVM `inlinehint`.
  - [x] `avocet doc`(HTML, `llms.txt`), LSP, MCP 연동.
  - [x] 모든 명령·형식·빌드 캐시 적중에서 같은 경고 보고: 캐시 표시 파일의 진단 저장과 재출력([DESIGN-TOOL-005](../design/tooling/workspace-build-cache.md)), `build`·`run`의 AI-JSON 경고와 `run` 진단 스트림 분리([ADR-0022](../adr/0022-build-and-run-diagnostic-reports.md), 승인).
  - [x] Release LLVM 객체 캐시의 API 상태 분리와 `@inline` 추적.
  - [x] Debug 영속 Cranelift 함수 캐시([DESIGN-CG-007](../design/codegen/object-cache.md), [ADR-0023](../adr/0023-persistent-object-cache.md)): 구현, 코드 생성의 해시 순서 의존 제거, CLI 회귀 테스트, 기존 방식과의 빌드 시간·재사용률 비교([보고서](../reports/release-validation/0.1.4-w8-language-attributes.md#증분-빌드-성능)).
- [x] [RFC-0020 Verification](../rfcs/0020-language-attributes.md#verification)의 정상·경계·실패 회귀를 Cranelift JIT·Debug/AOT, 실제 LLVM Release와 현재 WASM 경로에서 실행하고, 백엔드별 인라인 적용 범위와 미지원 범위를 보고서에 기록한 뒤 명세의 구현 예정 표시를 제거한다. 결과는 [w8 보고서](../reports/release-validation/0.1.4-w8-language-attributes.md)에 있다.
  - [x] Verification 항목별 테스트 대조와 백엔드별(J·D·L·W) 정확성 검증, 백엔드별 인라인 적용·미지원 범위 기록.
  - [x] WASM 성능 회귀 수정: 방출기 원인 두 가지를 고쳐 인라인 쪽 차이가 약 1%로 다른 백엔드와 같은 수준이 되었다.
  - [x] 명세의 구현 예정 표시 제거.
  - [x] 최종 변경 뒤 RFC-0020 Verification 전체 재검증.
  - [x] LLVM·Wasmtime 필수 조건의 전체 회귀 테스트와 결과 기록(502 통과, 기존 week97 결함 1 실패). w7 리스트 구조 비교의 LLVM lowering 결함(week97)은 별도로 관리한다.
  - [x] Debug·Release 증분 빌드 성능 측정(최초 빌드, 변경 없는 재빌드, 단일 함수 변경, API 상태 변경)과 보고서 기록.
  - [x] 설계·RFC·ADR·명세·보고서 일관성 확인, 문서 검사(문제 0), 신규 소스·테스트·문서 파일의 git 추적.

### 0.1.4-w9 — LANG-7 LLVM 및 혼합 실행

- [x] **LLVM descriptor 경로:** LLVM Map 값은 concrete `ValueLayouts` 크기·정렬과 typed release layout로 `ValueDescriptorV1`을 구성해 생성·삽입에 전달한다. Map 키 전용 `MapKeyKind`를 분리해 LLVM/Cranelift Map lowering에서 `ValueKind`를 재사용하지 않으며, descriptor/callback 코드는 프로그램 또는 JIT session 동안 유지한다. descriptor의 지원 타입 전체 및 연산 행렬은 다음 항목에서 계속 검증한다.
- [ ] **LLVM 읽기·변경 경로:** Map 인덱스 조회와 `get`, `contains`, `remove`, `keys`, `len`, COW, drop이 같은 descriptor ABI를 사용하게 한다. 결과 슬롯은 실제 레이아웃과 정렬로 할당하며 Optional/Result·레코드·튜플·중첩 List/Map·다중 워드 Id의 소유 복사와 이동을 검증한다.
- [x] **실제 LLVM 회귀:** 현재 LLVM Map 지원 레이아웃의 공식 픽스처가 생성·조회·교체·삭제·복사·전달·해제를 다룬다. Release 결과가 Debug/Cranelift와 같고, E2E가 함수별 LLVM 선택 수와 LLVM IR의 v1 ABI 호출을 확인한다. 복합·다중 워드 레이아웃은 descriptor 및 연산 항목에 남긴다.
- [ ] **혼합 모듈 경계:** Cranelift 함수가 생성한 Map을 LLVM 함수에 전달하고 반대 방향으로도 전달한다. 각 경계에서 clone, 변경, 반환 및 마지막 해제가 정확히 한 번 일어나는지 확인하고 함수·모듈 단위 혼합 빌드 결과를 비교한다.
- [x] **타깃·지원 판정:** 현재 LLVM Map 값 레이아웃과 미완성 범위를 지원표에 명시했다. 기존 native unsupported Map value 진단은 `check`·`run`·`build`가 일치하고, WASM Map 순회·enumerate는 source span의 `E4017`을 낸다. `week85_check_build_parity_e2e` 및 `week97_llvm_pools_maps_e2e`에서 검증했다.
- [ ] **PERF-5 및 메모리 게이트:** 기존 `map_scalar_lookup` 기준선을 같은 Release 환경에서 다시 측정하고, descriptor 읽기 경로의 시간·할당 수·메모리 사용량을 비교한다. `AVOCET_STRICT_ALLOC_AUDIT=1`과 ASAN 결과를 포함하고 회귀 허용 기준을 근거와 함께 기록한다.
- [ ] 결과를 [RFC-0008 검증표](../rfcs/0008-generic-map-value-storage.md#verification), [Map 값 저장 설계](../design/memory/generic-map-value-storage.md), 타깃 지원표 및 w10 통합 게이트에 반영한다. 미지원 또는 환경 제약으로 실행하지 못한 항목은 통과로 표시하지 않는다.
  - [x] 첫 LLVM descriptor vertical slice로 `str?` Map 값을 생성·조회·대입·COW·해제하고, JIT strict allocation audit 및 LLVM Release의 Debug 결과 일치를 검사한다([`map_optional_str.avo`](../../tests/llvm_values/map_optional_str.avo), [`week97_llvm_pools_maps_e2e.rs`](../../crates/avocet-cli/tests/week97_llvm_pools_maps_e2e.rs)).
  - [x] 해당 `str?` 값에 대한 `Map.remove`를 LLVM v1 ABI에 연결하고, 키 존재/부재와 내부 Optional `none`, COW 별칭 보존을 LLVM Release 및 strict JIT allocation audit에서 확인한다. 같은 픽스처에서 LLVM 선택 함수 2개와 Debug 결과 일치를 검사한다.
  - [x] LLVM `Map.remove`가 `i64`, `bool`, `f32`, `f64` payload 비트를 보존하는 별도 fixture를 strict JIT audit, Debug 및 LLVM Release에서 확인한다([`map_remove_scalars.avo`](../../tests/llvm_values/map_remove_scalars.avo)).
  - [x] 16-byte trivial `Id<T>` descriptor로 LLVM Map에 `Id<T>`와 niche `Id<T>?`를 저장하고 조회하며, direct `Id<T>`의 remove/COW/drop까지 128-bit slots와 v1 runtime calls로 strict JIT/Debug/LLVM Release에서 확인한다([`map_id_values.avo`](../../tests/llvm_values/map_id_values.avo)).
  - [x] 같은 LLVM fixture에서 `Map.contains`를 v1 borrowed lookup으로 연결해 삭제 전 true와 삭제 후 false를 확인한다.
  - [x] LLVM IR에서 optional-string descriptor factory와 Map v1 create/insert/get/remove/contains/drop 호출을 각각 확인해 fallback이 아닌 런타임 ABI 선택을 고정한다.
  - [x] 공통 LLVM descriptor 상수 생성과 실제 `ValueLayouts` size/alignment 및 typed release callback 연결을 구현했다. Map 키 표현은 `MapKeyKind`로 분리해 LLVM/Cranelift Map lowering이 `ValueKind`를 값 descriptor 분류에 재사용하지 않게 했다. `Entry?`, direct `Entry`, `(i64, str)`, `Result<i64, str>`, 지원 enum의 생성·조회·교체·COW가 strict JIT audit와 실제 LLVM Release에서 동작하고 descriptor/callback/scanner IR 및 LLVM 함수 선택을 확인한다([`map_composites.avo`](../../tests/llvm_values/map_composites.avo)).
  - [x] `map[index].field`의 owned record lookup 임시값을 필드 추출 뒤 해제하고, 참조 필드는 parent drop 전에 retain한다. direct `str`/scalar 필드 투영과 composite record COW가 strict allocation audit를 통과한다([`map_record_projection.avo`](../../tests/llvm_values/map_record_projection.avo)).
  - [x] `Map<i64, List<str>>` 및 `Map<i64, Map<i64, str>>`의 생성·스냅샷·대입·조회·중첩 길이·해제를 strict JIT audit와 실제 LLVM Release에서 검증했다. 같은 fixture에서 direct/optional Record·tuple·Result·enum·`List<str>`·nested Map 값의 owned get/remove 반환 payload도 확인한다([`map_composites.avo`](../../tests/llvm_values/map_composites.avo)). `Id<T>??` 같은 추가 nested Optional layout과 더 큰 cross-product은 계속 미완료다.
  - [x] LLVM `Map.get`을 `avocet_map_get_owned_v1` 및 owned Optional 결과 box 생성에 연결했다. composite fixture에서 `Entry?` Map의 hit value, stored `none`, missing key를 구분하고 descriptor callback IR 및 LLVM 함수 선택을 확인했다([`map_composites.avo`](../../tests/llvm_values/map_composites.avo), [`week97_llvm_pools_maps_e2e.rs`](../../crates/avocet-cli/tests/week97_llvm_pools_maps_e2e.rs)). `Id<T>?` Map의 `get`은 결과가 `Id<T>??`가 되어 현재 native lowering에서 `E4017`로 거부되므로 미지원으로 남긴다. 다른 nested get layouts와 전체 복합 연산 행렬도 미완료다.
  - [x] 하나의 혼합 Release 실행과 3-package workspace에서 Cranelift가 생성한 스칼라 Map과 LLVM 함수가 생성한 스칼라 Map을 반대 백엔드에 전달하고, 각 모듈 경계에서 조회·변경·COW·해제를 확인한다. workspace에 `(i64, str)`와 `{i64: str}` nested Map 값의 양방향 생성·전달·변경·스냅샷 보존 회귀를 추가해 LLVM module 2/3, LLVM function 11/13을 확인하고 strict JIT audit, Debug/Release 결과 일치 및 Linux ASAN(`detect_leaks=0`)을 통과했다([`map_mixed.avo`](../../tests/llvm_values/map_mixed.avo), [`map_mixed workspace`](../../tests/workspaces/map_mixed/Avocet.toml), [`week94_llvm_workspace_e2e.rs`](../../crates/avocet-cli/tests/week94_llvm_workspace_e2e.rs)). 정확한 clone/drop 횟수는 계측하지 않아 미검증이다.
  - [x] 타깃 지원표에 현재 LLVM v1 Map 지원 범위와 미완성 descriptor 범위를 기록했다. 기존 native unsupported Map value 진단 일치 및 WASM Map iteration/enumerate의 source 위치 `E4017` 회귀를 재실행했다([`target-support.md`](../reference/target-support.md), [`week85_check_build_parity_e2e.rs`](../../crates/avocet-cli/tests/week85_check_build_parity_e2e.rs), [`week97_llvm_pools_maps_e2e.rs`](../../crates/avocet-cli/tests/week97_llvm_pools_maps_e2e.rs)).
  - [x] 이전 기준선과 후보의 insert/lookup workload를 같은 Linux 호스트에서 30회 교대로 측정했다. 별도 순수 lookup fixture도 Map 준비와 조회 구간을 분리해 30회 비교했고 LLVM v1 get IR을 확인했다. 중앙값 변화는 100k +0.8%, 1m +0.9%이며 범위가 겹친다. 전체 프로세스 peak RSS 중앙값은 약 20 MiB와 270 MiB다([insert/lookup 보고서](../reports/benchmarks/0.1.4-w9-map-scalar-performance.md), [순수 lookup 보고서](../reports/benchmarks/0.1.4-w9-map-lookup-performance.md)). Map 전용 allocation 수, row storage, Rust 대조군, Windows, LSan과 전체 PERF-5 게이트는 미완료다.
  - [x] Linux nightly AddressSanitizer에서 런타임·MIR·FFI·HAL CI 테스트와 Cranelift JIT/FFI/UI 테스트를 실행하고, `week97_llvm_pools_maps_e2e map_` 11개, owned record projection, composite Map 및 direct Id Map 회귀와 복합값 mixed workspace 회귀를 통과했다. LLVM 생성 코드는 clang ASAN 계측 대상이 아니며 링크된 runtime과 Rust 테스트 프로세스가 계측 대상이다. Cranelift 대상 LeakSanitizer 프로세스는 로컬 커널의 ptrace 제약으로 실패해 LSan 전체 행렬은 미완료다.
  - [x] Runtime v1 descriptor unit tests에 counting callbacks를 두고 insert/contains/get/copy/remove/drop 및 COW callback 호출 횟수를 검사했다. owned get과 Map copy에서 clone 2회, remove가 추가 clone을 하지 않고, owned outputs 및 최종 Map drop에서 callback drop 3회를 확인한다. 공유 Map COW는 clone 1회와 두 Map의 최종 drop 2회를 확인하며 shared Map 헤더의 RC 0→1→0 전이도 검사한다. 16-byte Inline 값에서는 Map 생성/복사만 Avocet heap object 2개를 할당하고 get/insert/remove에 별도 Avocet payload allocation이 없으며, 모든 Map heap object를 해제한 뒤 live count가 0임을 검사한다([`values.rs`](../../runtime/avocet-rt/src/values.rs)). 이는 Avocet heap 계측이고 Rust HashMap bucket allocator 횟수와 mixed-module 경계 전체 clone/drop/RC 횟수는 여전히 미검증이다.
  - [ ] LLVM descriptor work still needs the full Optional/Result/record/tuple/enum/nested List/Map operation matrix; the current composite fixture is a partial slice only.

### 0.1.4-w10 — LANG-1·3~7 통합 검증 및 릴리스 게이트

- [ ] RFC-0008 검증 행렬을 Windows·Linux 네이티브에서 실행하고 `AVOCET_STRICT_ALLOC_AUDIT=1`, ASAN, 기존 CLI 회귀, JSON과 성능 기준선 결과를 기록한다. LLVM 실행을 검증하지 못하면 완료로 판정하지 않는다.
- [ ] LANG-1·3~6의 경계·상호작용 회귀와 LANG-7의 다중 워드·중첩 값·혼합 실행을 통합 검증한다. LANG-4 수치 연산의 승인 계약을 WASM에서 검증한다. 영문·한국어 명세, 설계와 지원표를 결과에 맞추고 공통 릴리스 게이트에 근거를 연결한다.

## Acceptance Criteria

- LANG-1·3~6은 확정된 API·의미론·지원 범위와 테스트 근거를 갖는다. 미결정 Attribute나 타깃을 완료로 표시하지 않는다.
- [RFC-0008의 Verification](../rfcs/0008-generic-map-value-storage.md#verification) 중 LANG-7 범위의 필수 검증에 재현 명령과 통과 근거가 있다. 특정 Optional 타입 예외, 트리 방출기 우회, 묵시적 LLVM fallback은 완료 근거로 인정하지 않는다.
- LANG-2는 RFC-0017 검토 전까지 보류 상태로 남는다. WASM-1과 PERF-2 범위도 별도로 표시한다. `python tools/check-docs.py`와 공통 릴리스 기준을 통과한다.

## Status

제안 일정이다. w1 기준선과 RFC-0008 승인은 완료했고, w2 LANG-7 공통 값 계약과 런타임 구현은 진행 중이다. LANG-4 W5의 수치 연산 의미론, JIT·Debug·실제 LLVM Release 회귀 및 성능 게이트는 RFC-0022와 [W5 성능 보고서](../reports/benchmarks/0.1.4-w5-numeric-performance.md)의 근거에 따라 완료했다. 런타임과 backend 호출부는 RFC-0008 논리 ABI로 이관했다. 반복 의미론은 승인된 RFC-0018·ADR-0019·IterationPlan 설계에 반영되었다. 메모리 자원 고갈 최적화 정책 RFC-0021은 Draft이고, Pool/Id identity 안정성 RFC-0023과 구조적 비교 RFC-0019는 승인됐으며 구현·회귀·성능 검증이 남아 있다. Attribute RFC-0020은 승인되어 ADR-0020과 설계에 따라 구현했고, RFC Verification 항목별 검증을 w8 보고서로 완료했다. LANG-2 및 함수형 조기 종료 범위는 RFC-0017 검토 후 별도로 결정한다. 0.1.2 사전 검토는 LANG-7 구현과 별도 범위로 유지한다.
