---
title: sort_by 병합의 원소 이동
id: DESIGN-MIR-002
type: design
status: active
implementation: partial
since: v0.1.3
last-reviewed: 2026-12-30
related: [RFC-0013, RFC-0011, ADR-0009, ADR-0011, ADR-0012, ADR-0013, DESIGN-MIR-001, DESIGN-MEM-002, DESIGN-MEM-004, DESIGN-MEM-006, DESIGN-CG-003, DESIGN-CG-004, DESIGN-CG-005]
---

# `sort_by` 병합의 원소 이동

## Overview

[RFC-0013](../../rfcs/0013-sort-merge-element-moves.md)을 구현하는 설계다. 결정은 [ADR-0013](../../adr/0013-sort-merge-element-moves.md)에 있다. MIR, Cranelift 네이티브, LLVM Release 경로에 반영되어 있다.

[`sort_by` 하강](optimization-pipeline.md)은 두 작업 목록 `a`와 `buf`를 번갈아 쓰는 bottom-up 병합 정렬이다. 현재 병합 쓰기 `buf[k] = a[i]`는 MIR에서 다음과 같다.

```text
dup($a[$i])
_t = $a[$i]
$b[$k] = _t        // 코드 생성: avocet_list_replace + 밀려난 원소 해제
```

이 설계는 힙 원소의 병합 쓰기를 내부 명령 `list_move` 하나로 바꾼다. 이 명령은 원소의 값 표현을 복사하며 참조 카운트를 바꾸지 않는다.

```text
list_move($b[$k], $a[$i])
```

## Goals and Non-goals

- **목표.** 힙 원소 `sort_by`의 병합 쓰기에서 참조 카운트 연산과 런타임 호출을 없앤다. 모든 백엔드가 같은 의미를 구현한다.
- **목표.** RFC-0013의 건전성 조건이 성립하지 않는 비교자에는 현재 하강을 유지한다.
- **목표.** 두 인덱스가 범위 안임을 증명한 `list_move`에는 범위 검사를 만들지 않는다. 증명하지 못하면 검사를 유지한다.
- **비목표.** 사용자 반복문에서 순열을 찾는 일반 최적화, 공개 문법이나 API, 짧은 구간의 삽입 정렬, 스칼라 원소 하강의 변경.

## Requirements

- [RFC-0013의 건전성 조건](../../rfcs/0013-sort-merge-element-moves.md#건전성-조건) 1–4.
- 범위 실패는 [ADR-0009](../../adr/0009-list-index-out-of-bounds.md)의 리스트 범위 트랩을 따른다.
- LLVM의 원소 접근 태그는 [ADR-0012](../../adr/0012-llvm-list-tbaa.md)를 따른다.
- 비교자 매개변수의 빌림은 [ADR-0011](../../adr/0011-borrowed-sort-comparator-elements.md)을 따른다.
- 범위 검사는 [RFC-0013의 근거](../../rfcs/0013-sort-merge-element-moves.md#범위-검사-제거)가 CFG에서 확인된 경우에만 제거한다.

## Design Principles

- 예외는 드러나게 둔다. 원소 대입에 표시를 붙이지 않고 별도 명령을 두어, 이 명령을 모르는 패스나 백엔드는 조용히 틀리지 않고 컴파일 오류가 되게 한다.
- 참조 카운트의 건전성은 하강이 보장한다. MIR 패스는 순열 성질을 증명하지 않으며, 명령을 만들 수 있는 곳을 `sort_by` 하강 하나로 제한한다.
- 인덱스의 범위는 MIR이 증명한다. 하강이 넘기는 병합 변수는 힌트일 뿐이다. 힌트나 하강이 틀리면 검사가 남을 뿐 잘못된 메모리에 접근하지 않는다.

## Invariants

- `list_move`는 `sort_by` 하강만 만든다. 목적지와 원본은 그 하강이 만든 두 작업 목록이다.
- 패스 경계에서 두 작업 목록은 같은 원소의 다중 집합을 담는다. 각 패스는 목적지의 `[0, n)` 칸을 정확히 한 번씩 쓰고 원본의 각 칸을 정확히 한 번씩 읽는다.
- 패스 도중에는 작업 목록을 해제하거나 소유 값으로 읽지 않는다. 비교자가 작업 목록에 접근하지 않는다.
- 비교자 본문에 정지점(`await`, `task.sleep_ms`)이 있으면 `list_move`를 만들지 않는다.
- `in_bounds`가 참인 `list_move`는 모든 실행 경로에서 `0 ≤ dst_index < len(dst)`이고 `0 ≤ src_index < len(src)`이다. 이 값은 [범위 증명](#범위-증명)만 참으로 바꾼다. 증명은 CFG를 만들 때 하므로, 이후 패스는 작업 목록의 길이와 병합 변수의 값을 바꾸지 않아야 한다.
- 트랩 경로는 해제를 실행하지 않는다. 이 성질을 바꾸는 변경은 이 설계를 다시 검토한다.
- [MIR 파이프라인](optimization-pipeline.md#invariants)의 소유 개수 보존은 `list_move`에 한해 명령 단위가 아니라 패스 경계에서 성립한다. Perceus와 백엔드는 `list_move`에 소유권 명령을 넣지 않는다.

## Data Structures

### HIR

`expand_merge_sort`는 병합 쓰기를 내부 메서드 호출 `buf.__list_move(k, a, i, n, w, lo, mid, hi, i, j)`로 만든다. 앞의 세 인자가 이동의 피연산자이고, 나머지는 범위 증명에 쓸 병합 변수다. 병합 변수는 코드로 나오지 않는다. 결과 타입은 `()`다. 사용자 코드에서는 `__` 접두사 메서드를 해석하지 않으므로 이 호출을 쓸 수 없다. 기존 `__slice`와 같은 방식이다.

### MIR

```rust
MirInst::ListMove {
    dst: MirPlace,
    dst_index: MirOperand,
    src: MirPlace,
    src_index: MirOperand,
    site: (u32, u32),
    in_bounds: bool,
    span: ByteSpan,
}
```

CFG 생성이 `__list_move` 호출을 이 명령으로 바꾼다. `site`는 범위 트랩이 보고할 `sort_by` 호출 위치다. `in_bounds`는 두 인덱스를 모두 증명했는지 나타내며 처음에는 거짓이다. 덤프 형식은 `list_move(dst[k], src[i])`이고, 증명된 이동은 뒤에 ` in bounds`가 붙는다. `verify`는 `dst`와 `src`가 같은 원소 타입의 리스트이고, 원소 타입이 `needs_rc`이며, 두 인덱스가 `i64`인지 확인한다.

## Algorithms

### `sort_by` 하강

1. 원소 타입이 `needs_rc`가 아니면 현재 하강을 쓴다.
2. 비교자가 클로저 리터럴이면 본문을 훑어 정지점을 찾는다. `await` 식과 `task.sleep_ms` 호출이 정지점이다. 인라인되는 중첩 클로저 리터럴의 본문도 훑는다. 하나라도 있으면 현재 하강을 쓴다. 함수 이름 비교자는 동기 함수 호출이므로 이 프레임에 취소 지점을 만들지 않는다.
3. 그 밖에는 `take_left` 분기와 그 반대 분기의 원소 대입을 각각 `buf[k]`에 `a[i]`와 `a[j]`를 옮기는 `__list_move` 호출로 만든다. 비교 호출과 인덱스 증가 순서는 바꾸지 않는다.

### 범위 증명

[`merge_bounds.rs`](../../../crates/avocet-mir/src/merge_bounds.rs)가 코드 생성용 CFG를 만든 직후 정렬마다 실행한다. 진단용으로 먼저 만드는 CFG와 분석 전용 하강(`lower_and_check`)에서는 비용을 아끼려고 실행하지 않으며, 그 CFG의 `in_bounds`는 거짓으로 남는다. 증명할 관계와 그것으로 충분한 이유는 [RFC-0013](../../rfcs/0013-sort-merge-element-moves.md#범위-검사-제거)에 있다.

1. **시작점.** `n`에 대입하는 명령이 CFG에 하나뿐이고 그 블록이 모든 이동을 지배하는지 확인한다. 아니면 증명을 포기한다.
2. **후보 관계.** 반복문 헤더마다 다음 관계가 모두 성립한다고 가정한다.
   - 등식: `k = i + j - mid`, `len(dst) = n`, `len(src) = n`
   - 부등식: `w ≥ 1`, `0 ≤ lo`, `lo ≤ i`, `i ≤ mid`, `mid ≤ j`, `j ≤ hi`, `hi ≤ n`
   - 비교자 안의 반복문을 위한 부등식: `i < mid`, `j < hi`, `k < hi`. 병합 조건을 검사한 뒤 이동하기 전에 있는 반복문이 검사 결과를 잊지 않게 한다.
3. **경로 추적.** 시작점과 각 헤더에서 다음 헤더까지 모든 경로를 따라간다. 병합 변수와 그것으로 계산한 임시 값은 기호의 일차식으로, 리스트는 길이로 나타내고, 분기 조건은 부등식으로 모은다. 다른 값은 추적하지 않으며, 분석이 모르는 명령이 쓴 값은 잊는다. 리스트를 수신자로 하는 메서드 호출과 `mut` 인자는 그 리스트의 길이를 잊게 한다. 전체 범위 `__slice`의 결과는 원본과 길이가 같다.
4. **고정점.** 헤더에 도달한 경로가 확인하지 못한 관계는 그 헤더에서 지우고 다시 추적한다. 관계는 줄기만 하므로 반드시 끝난다. 끝났을 때 남은 관계는 귀납으로 항상 성립한다.
5. **판정.** 남은 관계에서 모든 이동의 두 인덱스가 범위 안이면 그 정렬의 이동에 `in_bounds`를 표시한다. 하나라도 실패하면 아무것도 표시하지 않는다.

부등식이 성립하는지는 그 부정을 더한 식들이 모순인지로 판단한다. 푸리에–모츠킨 소거를 쓰며, 계수의 최대공약수로 나눠 정수라는 사실도 이용한다. 계수가 `i64`를 넘거나 식이 128개를 넘으면 증명하지 못한 것으로 본다. `i64` 산술은 넘치면 트랩하므로 계속 실행되는 경로의 값은 수학적인 값과 같다.

블록을 10,000번 넘게 방문하거나 기호가 16개를 넘으면 포기한다. 테스트의 비교자는 정렬마다 71–153번 방문했다.

### 패스별 처리

| 패스 | `list_move` 처리 |
| --- | --- |
| [Perceus](../memory/perceus.md) | `dst`와 `src`의 루트 지역 변수를 사용으로 센다. 소유가 필요한 위치가 아니며 밀려나는 값이 없으므로 `dup`·`drop`을 넣지 않는다. |
| [FBIP](../memory/fbip.md) | `dst`를 고치는 명령으로 본다. 같은 블록의 `dup(dst)`…`drop(dst)` 상쇄는 이 명령을 넘지 않는다. |
| [탈출 분석](../memory/stack-promotion.md) | 두 리스트를 읽고 고치지만 탈출시키지 않는다. 원소는 이미 리스트 안에 있던 값이다. |
| [유일성](../memory/copy-on-write.md) | `dst`는 원소 쓰기와 같이 유일해야 하고, 증명하지 못하면 `make_unique`를 넣는다. `src`는 읽기다. 작업 목록은 새 슬라이스이므로 검사가 생기지 않는다. |
| `codegen_support` | 지원 명령으로 받는다. |
| MIR 인라이너, `task_outline` | 다른 명령처럼 그대로 옮긴다. |

### 코드 생성

공통 순서는 다음과 같다.

1. `in_bounds`가 거짓이면 `src_index`를 `src`의 길이와, `dst_index`를 `dst`의 길이와 부호 없이 비교한다. 실패하면 `avocet_trap_list_bounds(index, len, line, col)` 경로로 간다. 위치는 `sort_by` 호출 위치다.
2. 두 리스트의 데이터 포인터를 적재한다.
3. `src` 칸의 워드를 적재해 `dst` 칸에 저장한다. 참조 카운트 함수와 원소 쓰기 런타임 함수를 호출하지 않는다.

## Interfaces and Contracts

- **입력.** `dst`와 `src`는 원소 타입이 같은 리스트다. 그 원소 타입은 `needs_rc`이며 [값 배치](../memory/value-layout.md)에서 간격 8의 포인터 워드다.
- **출력.** `dst[dst_index]`가 `src[src_index]`의 워드가 된다. 다른 칸, 두 리스트의 길이와 용량, 모든 참조 카운트는 바뀌지 않는다.
- **소유권.** 명령은 참조를 만들거나 소비하지 않는다. 건전성은 [Invariants](#invariants)의 패스 조건으로 보장한다.

## Error Handling and Edge Cases

- **범위.** 증명되지 않은 이동은 두 인덱스 중 하나라도 범위 밖이면 트랩한다. 증명된 이동은 범위를 벗어날 수 없으므로 검사하지 않는다. 사용자 리스트 인덱스 쓰기도 [ADR-0014](../../adr/0014-list-index-write-bounds.md)에 따라 범위 밖에서 트랩한다.
- **순서를 정의하지 않는 비교자.** 증명은 비교자의 결과를 가정하지 않는다. 항상 참이거나 호출마다 바뀌는 비교자도 범위를 벗어나지 않으며 원소를 하나씩 모두 돌려준다.
- **비교자 트랩.** 패스 도중 비교자가 트랩해도 AOT는 종료하고, JIT는 해제 없이 반환하며, WASM은 인스턴스를 중단한다. 중간 상태의 작업 목록은 해제되지 않는다.
- **취소.** 정지점이 있는 비교자는 현재 하강을 쓰므로 `await.cancelled` 블록이 작업 목록을 해제해도 참조 카운트가 맞다.
- **원소 수.** 길이 0과 1은 정렬 반복문에 들어가지 않는다. 마지막 구간이 짧은 패스도 `[0, n)`을 모두 쓴다(`mid`와 `hi`를 `n`으로 제한).
- **같은 객체가 여러 칸에 있는 입력.** 다중 집합 논증은 같은 객체가 여러 번 들어 있어도 성립한다.

## Backend-specific Considerations

- **Cranelift(JIT, Debug AOT).** [`jit_ownership.rs`](../../../crates/avocet-codegen-cranelift/src/support/ownership.rs)의 지원 판정과 [`jit.rs`](../../../crates/avocet-codegen-cranelift/src/cfg/insts.rs)의 CFG 하강에 추가했다. 증명되지 않은 이동의 범위 검사는 런타임의 기존 리스트 길이·범위 트랩 인터페이스를 쓴다.
- **MLIR·LLVM Release.** [`lower/insts.rs`](../../../crates/avocet-codegen-mlir/src/lower/insts.rs)가 `avocet.list_move` 연산 하나를 만들고 `in_bounds`와 `line`·`col`을 속성으로 넘긴다. [`llvm_lower.rs`](../../../crates/avocet-codegen-mlir/src/llvm_lower.rs)는 `in_bounds`가 거짓일 때만 두 범위 검사를 내보내고, 데이터 포인터 적재에 `list.header`, 원소 적재·저장에 `list.elem` 태그를 붙인다. [`native_release.rs`](../../../crates/avocet-codegen-mlir/src/native_release.rs)는 두 리스트가 `AvocetList`이고 간격이 8일 때 받는다. 검사가 `avocet.list_move` 안에 있으므로 `AvocetBoundsCheck`를 다루는 `bounds_flow`는 이 검사를 보지 않으며, 빌드 요약의 `cfg-bce`에도 세지 않는다.
- **WASM.** [`wasm_emit.rs`](../../../crates/avocet-codegen-mlir/src/wasm_emit.rs)가 `in_bounds`가 거짓일 때만 범위를 검사하고, 기존 `emit_memref_addr`로 두 주소를 계산해 적재·저장한다. 다만 현재 WASM 하강은 작업 버퍼를 만드는 `__slice` 호출을 지원하지 않아, 힙 원소 `sort_by` 프로그램은 `list_move` 실행까지 도달하지 못한다.
- 어느 백엔드든 하강할 수 없으면 기존 함수 단위 대체 규칙을 따른다.

## Performance Considerations

병합 쓰기마다 런타임 호출 세 개(`avocet_dup`, `avocet_list_replace`, `avocet_drop_deferred`)가 사라진다. 호출이 없어지면 병합 반복문에 비교 외의 호출이 남지 않아, LLVM이 TBAA로 작업 목록 헤더 적재를 반복문 밖으로 옮길 수 있다. IR 후처리 시제품에서 `record_sort` 순 실행 시간이 50,000개 47%, 500,000개 43% 줄었다([RFC-0013](../../rfcs/0013-sort-merge-element-moves.md#motivation)).

범위 검사를 제거하면 이동마다 길이 적재 두 번과 비교·분기 두 번이 더 사라진다. `clang -O3`는 이 검사를 스스로 제거하지 못했다. 제거 전후의 실행 시간과 증명이 늘리는 컴파일 시간은 [측정 보고서](../../reports/benchmarks/rfc-0013-sort-move-bounds-checks.md)에 있다. 증명은 `list_move`를 만든 함수에서만 실행하므로 힙 원소를 정렬하지 않는 함수의 컴파일 시간은 바뀌지 않는다.

## Testing and Verification

| 대상 | 테스트 |
| --- | --- |
| MIR 형태 | [`mvs_copy_on_write_tests.rs`](../../../crates/avocet-mir/tests/mvs_copy_on_write_tests.rs): 힙 원소 병합 쓰기가 `list_move`이고 `dup($a`가 없다. 정지점이 있는 비교자와 스칼라 원소는 현재 형태를 유지한다. 작업 목록에 `make_unique`가 없다. |
| 범위 증명 | `merge_bounds.rs`의 단위 테스트: 이동이 범위를 벗어날 수 있도록 비교 조건, 증가량, 작업 목록의 길이를 바꾸거나 병합 변수를 틀리게 주면 증명이 실패한다. 정수 해가 있는 식을 모순으로 판정하지 않는다. `mvs_copy_on_write_tests.rs`의 `sort_by_moves_are_proven_in_bounds`: 함수 이름, 여러 키, 반복문, 중첩 정렬, 캡처한 변수를 고치는 비교자가 모두 증명된다. |
| 검사 유지 | [`ui_jit_tests.rs`](../../../crates/avocet-codegen-cranelift/tests/ui_jit_tests.rs)의 `unproven_sort_moves_are_checked`: 증명되지 않은 이동은 범위 밖에서 `E3023`으로 끝난다. [`llvm_noalias_and_release_tests.rs`](../../../crates/avocet-codegen-mlir/tests/llvm_noalias_and_release_tests.rs)의 `sort_moves_are_checked_unless_proven_in_bounds`: LLVM IR의 검사가 증명 여부를 따른다. |
| 비교자와 길이 | `llvm_pools_and_maps_e2e.rs`의 `sort_by_moves_stay_in_bounds_for_every_comparator`: 길이 0–33에서 순서를 정의하지 않는 비교자를 포함해 원소가 빠지거나 겹치지 않는다. |
| 실행 결과 | [`llvm_pools_and_maps_e2e.rs`](../../../crates/avocet-cli/tests/llvm_pools_and_maps_e2e.rs): JIT·Debug·LLVM Release에서 문자열·레코드·중첩 레코드·옵션 원소, 중복 키, 길이 0·1·2·홀수, 원본 보존, 소유 사용·`mut`·함수 이름 비교자의 결과가 같다. |
| 트랩과 취소 | 비교자 안 범위 트랩의 JIT·AOT 진단, 정지점이 있는 비교자의 실행 결과와 할당 감사 |
| LLVM IR | 병합 반복문에 `avocet_dup`, `avocet_list_replace`, `avocet_drop_deferred`가 없고 원소 접근에 `list.elem` 태그가 있다. |
| 메모리 | 엄격 할당 감사(`language_ui_fixtures_and_native_values_e2e`), 회수 검사(`memory_heap_value_release_e2e`), CI의 ASAN·LSAN |
| 성능 | `measure_baseline.py --runs 15`의 `record_sort` Rust 대비 배율, `compare_releases.py` 전체 언어 기능 입력 |

## Implementation Status

MIR 형태·유일성 추적·Cranelift 및 LLVM Release 원소 이동을 구현했다. MIR 단위 테스트와 LLVM Release/Cranelift Debug 정렬 e2e가 통과했다. 성능 측정은 [RFC-0013 검증 보고서](../../reports/benchmarks/rfc-0013-sort-list-move.md)에 기록했으며 `record_sort` 두 입력에서 Rust 대비 2배 이내다. WASM에서 정렬을 막는 `__slice` 미지원 때문에 백엔드 일관성 검증은 끝나지 않았다. 범위 증명과 검사 제거를 네이티브 두 백엔드에 구현했고, 정렬의 엄격 할당 감사와 ASAN·LSAN 검증을 마쳤다([측정 보고서](../../reports/benchmarks/rfc-0013-sort-move-bounds-checks.md)). 정지점이 있는 비교자가 취소될 때의 메모리 검증과 전체 릴리스 비교는 아직 수행하지 않았다.

## Known Limitations

- 정지점이 있는 비교자는 현재 하강을 쓰므로 이득이 없다.
- 증명은 `list_move`만 다룬다. 비교자에 넘길 `a[i]`와 `a[j]`를 읽을 때의 범위 검사는 남는다.
- 한 정렬의 `n`에 대입하는 명령이 CFG에 여러 번 나오면 증명하지 않고 검사를 유지한다. 여러 출구에 복제되는 본문 안의 정렬이 여기에 해당한다.
- 방문 횟수, 식, 기호의 한도를 넘는 복잡한 비교자도 검사를 유지한다.
- 스칼라 원소는 대상이 아니다. 원소 쓰기에 소유권 연산이 없어 이득이 없다.
- 순열 성질을 증명하지 않고 하강 구조에 의존한다. 다른 컬렉션 메서드에 적용하려면 같은 조건을 따로 확인해야 한다.

## Related Documents

[RFC-0013](../../rfcs/0013-sort-merge-element-moves.md) · [MIR 최적화 파이프라인](optimization-pipeline.md) · [Perceus](../memory/perceus.md) · [Copy-on-Write](../memory/copy-on-write.md) · [LLVM 백엔드](../codegen/llvm.md)
