---
title: sort_by 병합의 원소 이동
id: DESIGN-MIR-002
type: design
status: active
implementation: partial
since: v0.1.3
last-reviewed: 2026-12-19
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
- **비목표.** 사용자 반복문에서 순열을 찾는 일반 최적화, 공개 문법이나 API, 짧은 구간의 삽입 정렬, 스칼라 원소 하강의 변경.

## Requirements

- [RFC-0013의 건전성 조건](../../rfcs/0013-sort-merge-element-moves.md#건전성-조건) 1–4.
- 범위 실패는 [ADR-0009](../../adr/0009-list-index-out-of-bounds.md)의 리스트 범위 트랩을 따른다.
- LLVM의 원소 접근 태그는 [ADR-0012](../../adr/0012-llvm-list-tbaa.md)를 따른다.
- 비교자 매개변수의 빌림은 [ADR-0011](../../adr/0011-borrowed-sort-comparator-elements.md)을 따른다.

## Design Principles

- 예외는 드러나게 둔다. 원소 대입에 표시를 붙이지 않고 별도 명령을 두어, 이 명령을 모르는 패스나 백엔드는 조용히 틀리지 않고 컴파일 오류가 되게 한다.
- 건전성은 하강이 보장한다. MIR 패스는 순열 성질을 증명하지 않으며, 명령을 만들 수 있는 곳을 `sort_by` 하강 하나로 제한한다.

## Invariants

- `list_move`는 `sort_by` 하강만 만든다. 목적지와 원본은 그 하강이 만든 두 작업 목록이다.
- 패스 경계에서 두 작업 목록은 같은 원소의 다중 집합을 담는다. 각 패스는 목적지의 `[0, n)` 칸을 정확히 한 번씩 쓰고 원본의 각 칸을 정확히 한 번씩 읽는다.
- 패스 도중에는 작업 목록을 해제하거나 소유 값으로 읽지 않는다. 비교자가 작업 목록에 접근하지 않는다.
- 비교자 본문에 정지점(`await`, `task.sleep_ms`)이 있으면 `list_move`를 만들지 않는다.
- 트랩 경로는 해제를 실행하지 않는다. 이 성질을 바꾸는 변경은 이 설계를 다시 검토한다.
- [MIR 파이프라인](optimization-pipeline.md#invariants)의 소유 개수 보존은 `list_move`에 한해 명령 단위가 아니라 패스 경계에서 성립한다. Perceus와 백엔드는 `list_move`에 소유권 명령을 넣지 않는다.

## Data Structures

### HIR

`expand_merge_sort`는 병합 쓰기를 내부 메서드 호출 `buf.__list_move(k, a, i)`로 만든다. 결과 타입은 `()`다. 사용자 코드에서는 `__` 접두사 메서드를 해석하지 않으므로 이 호출을 쓸 수 없다. 기존 `__slice`와 같은 방식이다.

### MIR

```rust
MirInst::ListMove {
    dst: MirPlace,
    dst_index: MirOperand,
    src: MirPlace,
    src_index: MirOperand,
    span: ByteSpan,
}
```

CFG 생성이 `__list_move` 호출을 이 명령으로 바꾼다. 덤프 형식은 `list_move(dst[k], src[i])`다. `verify`는 `dst`와 `src`가 같은 원소 타입의 리스트이고, 원소 타입이 `needs_rc`이며, 두 인덱스가 `i64`인지 확인한다.

## Algorithms

### `sort_by` 하강

1. 원소 타입이 `needs_rc`가 아니면 현재 하강을 쓴다.
2. 비교자가 클로저 리터럴이면 본문을 훑어 정지점을 찾는다. `await` 식과 `task.sleep_ms` 호출이 정지점이다. 인라인되는 중첩 클로저 리터럴의 본문도 훑는다. 하나라도 있으면 현재 하강을 쓴다. 함수 이름 비교자는 동기 함수 호출이므로 이 프레임에 취소 지점을 만들지 않는다.
3. 그 밖에는 `take_left` 분기와 그 반대 분기의 원소 대입을 각각 `buf.__list_move(k, a, i)`와 `buf.__list_move(k, a, j)`로 만든다. 비교 호출과 인덱스 증가 순서는 바꾸지 않는다.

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

1. `src_index`를 `src`의 길이와, `dst_index`를 `dst`의 길이와 부호 없이 비교한다. 실패하면 `avocet_trap_list_bounds(index, len, line, col)` 경로로 간다. 위치는 `sort_by` 호출 위치다.
2. 두 리스트의 데이터 포인터를 적재한다.
3. `src` 칸의 워드를 적재해 `dst` 칸에 저장한다. 참조 카운트 함수와 원소 쓰기 런타임 함수를 호출하지 않는다.

## Interfaces and Contracts

- **입력.** `dst`와 `src`는 원소 타입이 같은 리스트다. 그 원소 타입은 `needs_rc`이며 [값 배치](../memory/value-layout.md)에서 간격 8의 포인터 워드다.
- **출력.** `dst[dst_index]`가 `src[src_index]`의 워드가 된다. 다른 칸, 두 리스트의 길이와 용량, 모든 참조 카운트는 바뀌지 않는다.
- **소유권.** 명령은 참조를 만들거나 소비하지 않는다. 건전성은 [Invariants](#invariants)의 패스 조건으로 보장한다.

## Error Handling and Edge Cases

- **범위.** 두 인덱스 중 하나라도 범위 밖이면 트랩한다. 사용자 리스트 인덱스 쓰기도 [ADR-0014](../../adr/0014-list-index-write-bounds.md)에 따라 범위 밖에서 트랩한다. 하강의 반복문 구조상 이동 인덱스 위반은 실제로 일어나지 않는다.
- **비교자 트랩.** 패스 도중 비교자가 트랩해도 AOT는 종료하고, JIT는 해제 없이 반환하며, WASM은 인스턴스를 중단한다. 중간 상태의 작업 목록은 해제되지 않는다.
- **취소.** 정지점이 있는 비교자는 현재 하강을 쓰므로 `await.cancelled` 블록이 작업 목록을 해제해도 참조 카운트가 맞다.
- **원소 수.** 길이 0과 1은 정렬 반복문에 들어가지 않는다. 마지막 구간이 짧은 패스도 `[0, n)`을 모두 쓴다(`mid`와 `hi`를 `n`으로 제한).
- **같은 객체가 여러 칸에 있는 입력.** 다중 집합 논증은 같은 객체가 여러 번 들어 있어도 성립한다.

## Backend-specific Considerations

- **Cranelift(JIT, Debug AOT).** [`jit_ownership.rs`](../../../crates/avocet-codegen-cranelift/src/support/ownership.rs)의 지원 판정과 [`jit.rs`](../../../crates/avocet-codegen-cranelift/src/cfg/insts.rs)의 CFG 하강에 추가했다. 범위 검사는 런타임의 기존 리스트 길이·범위 트랩 인터페이스를 쓴다.
- **MLIR·LLVM Release.** [`lower/insts.rs`](../../../crates/avocet-codegen-mlir/src/lower/insts.rs)가 두 `AvocetBoundsCheck`와 `avocet.list_move` 연산을 만든다. [`llvm_lower.rs`](../../../crates/avocet-codegen-mlir/src/llvm_lower.rs)는 데이터 포인터 적재에 `list.header`, 원소 적재·저장에 `list.elem` 태그를 붙인다. [`native_release.rs`](../../../crates/avocet-codegen-mlir/src/native_release.rs)는 두 리스트가 `AvocetList`이고 간격이 8일 때 받는다. 범위 검사의 제거는 기존 `bounds_flow` 규칙을 따른다.
- **WASM.** [`wasm_emit.rs`](../../../crates/avocet-codegen-mlir/src/wasm_emit.rs)가 기존 `emit_memref_addr`로 두 주소를 계산해 적재·저장한다. 다만 현재 WASM 하강은 작업 버퍼를 만드는 `__slice` 호출을 지원하지 않아, 힙 원소 `sort_by` 프로그램은 `list_move` 실행까지 도달하지 못한다.
- 어느 백엔드든 하강할 수 없으면 기존 함수 단위 대체 규칙을 따른다.

## Performance Considerations

병합 쓰기마다 런타임 호출 세 개(`avocet_dup`, `avocet_list_replace`, `avocet_drop_deferred`)가 사라진다. 호출이 없어지면 병합 반복문에 비교 외의 호출이 남지 않아, LLVM이 TBAA로 작업 목록 헤더 적재를 반복문 밖으로 옮길 수 있다. IR 후처리 시제품에서 `record_sort` 순 실행 시간이 50,000개 47%, 500,000개 43% 줄었다([RFC-0013](../../rfcs/0013-sort-merge-element-moves.md#motivation)). 범위 검사 두 개는 남는다. 제거 여부는 구현 후 측정해 정한다.

## Testing and Verification

구현할 때 다음 테스트를 추가한다.

| 대상 | 테스트 |
| --- | --- |
| MIR 형태 | [`mvs_copy_on_write_tests.rs`](../../../crates/avocet-mir/tests/mvs_copy_on_write_tests.rs): 힙 원소 병합 쓰기가 `list_move`이고 `dup($a`가 없다. 정지점이 있는 비교자와 스칼라 원소는 현재 형태를 유지한다. 작업 목록에 `make_unique`가 없다. |
| 실행 결과 | [`llvm_pools_and_maps_e2e.rs`](../../../crates/avocet-cli/tests/llvm_pools_and_maps_e2e.rs): JIT·Debug·LLVM Release에서 문자열·레코드·중첩 레코드·옵션 원소, 중복 키, 길이 0·1·2·홀수, 원본 보존, 소유 사용·`mut`·함수 이름 비교자의 결과가 같다. |
| 트랩과 취소 | 비교자 안 범위 트랩의 JIT·AOT 진단, 정지점이 있는 비교자의 실행 결과와 할당 감사 |
| LLVM IR | 병합 반복문에 `avocet_dup`, `avocet_list_replace`, `avocet_drop_deferred`가 없고 원소 접근에 `list.elem` 태그가 있다. |
| 메모리 | 엄격 할당 감사(`language_ui_fixtures_and_native_values_e2e`), 회수 검사(`memory_heap_value_release_e2e`), CI의 ASAN·LSAN |
| 성능 | `measure_baseline.py --runs 15`의 `record_sort` Rust 대비 배율, `compare_releases.py` 전체 언어 기능 입력 |

## Implementation Status

MIR 형태·유일성 추적·Cranelift 및 LLVM Release 원소 이동을 구현했다. MIR 단위 테스트와 LLVM Release/Cranelift Debug 정렬 e2e가 통과했다. 성능 측정은 [RFC-0013 검증 보고서](../../reports/benchmarks/rfc-0013-sort-list-move.md)에 기록했으며 `record_sort` 두 입력에서 Rust 대비 2배 이내다. WASM에서 정렬을 막는 `__slice` 미지원 때문에 백엔드 일관성 검증은 끝나지 않았다. 엄격 할당 감사, 회수 감사, ASAN·LSAN 및 전체 릴리스 비교도 아직 수행하지 않았다.

## Known Limitations

- 정지점이 있는 비교자는 현재 하강을 쓰므로 이득이 없다.
- 스칼라 원소는 대상이 아니다. 원소 쓰기에 소유권 연산이 없어 이득이 없다.
- 순열 성질을 증명하지 않고 하강 구조에 의존한다. 다른 컬렉션 메서드에 적용하려면 같은 조건을 따로 확인해야 한다.

## Related Documents

[RFC-0013](../../rfcs/0013-sort-merge-element-moves.md) · [MIR 최적화 파이프라인](optimization-pipeline.md) · [Perceus](../memory/perceus.md) · [Copy-on-Write](../memory/copy-on-write.md) · [LLVM 백엔드](../codegen/llvm.md)
