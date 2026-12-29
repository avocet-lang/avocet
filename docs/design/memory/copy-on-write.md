---
title: Copy-on-Write
id: DESIGN-MEM-004
type: design
status: active
implementation: verified
since: v0.1.0
last-reviewed: 2026-12-27
related: [DESIGN-MEM-001, DESIGN-MEM-002, DESIGN-MIR-001, ADR-0001]
---

# Copy-on-Write

## Overview

`let b = a` 뒤에 두 바인딩은 한 객체를 공유한다. `a.x = 1`이 `b`에 보이지 않도록, 객체를 고치기 직전에 단독 소유가 아니면 복사한다.

## Algorithms

필드나 원소를 고치는 명령마다 바깥쪽부터 `make_unique`를 넣는다. `o.inner.items[0] = 9`는 `o`, `o.inner`, `o.inner.items` 순서로 단독 소유로 만든다.

`make_unique`는 헤더가 `0`이면 그대로 두고, 아니면 다음을 한다.

1. 한 단계만 복사하고 자식마다 참조를 하나 얻는다.
2. 복사본을 원래 자리에 저장한다.
3. 공유하던 객체를 해제한다.

레코드, 바이트열, 리스트, 맵에 각각 런타임 함수가 있다. 풀도 같은 규칙을 따르며 복사본이 [풀 식별자](pool-and-handle.md)를 유지한다.

## Invariants

- 쓰기는 이름을 지정한 바인딩에만 보인다.
- 바깥 객체를 먼저 단독 소유로 만든다. 안쪽만 복사하면 공유된 바깥 객체를 고치게 된다.
- 객체가 자신을 담게 되는 저장은 먼저 복사하므로 포인터 순환이 생기지 않는다.
- 고정된 객체와 원자적 공유 객체, 정적 상수는 항상 복사 경로로 간다. 고정된 레코드·튜플·리스트의 유일한 소유자가 고치면 자식은 참조를 늘리지 않고 복사본으로 옮기고, 원래 객체는 [고정 해제](../runtime/ffi.md#고정pin)까지 맡긴다. 복사본은 고정되지 않았으므로 다음 쓰기부터는 제자리에서 고친다.
- 생성 코드가 리스트 버퍼에 원소를 직접 쓰는 곳은 모두 `make_unique`가 돌려준 리스트에 쓴다. 고정은 여기서만 검사한다. 검사를 없애는 분석은 고정, 고정 해제, 리스트를 넘겨받는 호출 뒤에 단독 소유 증명을 버린다.
- 스택에 둔 값에는 검사를 넣지 않는다. 탈출 분석이 다른 바인딩에서 쓰기를 볼 수 없음을 보장한다.

## Performance Considerations

단독 소유일 때의 비용은 헤더를 한 번 읽는 것이다. 반복문에서 이미 단독 소유임이 증명되면 검사를 없앤다. 3천만 회 갱신하는 `cow_loop`의 결과는 [성능 보고서](../../reports/benchmarks/week58-cpu-and-simd-performance.md#cow-탐침)에 있다.

## List Mutation Ownership

`push`, `insert`, `pop`, `remove`, `clear`는 먼저 변경 대상 List branch를 단독 소유로 만든다. 탈출 분석은 이 메서드들의 수신자를 힙에 둔다. 스택 객체는 단독 소유로 판정되지 않아, 스택에 두면 고칠 때마다 해제되지 않는 힙 복사본이 생긴다. `b.items.push(v)`처럼 수신자가 필드나 원소면 그것을 담은 `b`도 힙에 둔다.

런타임의 `insert_bytes`와 `remove_bytes`는 stride 크기만큼 slot을 raw move하고 참조 카운트를 조작하지 않는다. 호출자는 삽입할 참조 값의 List 소유권을 먼저 복제한다. 제거 결과는 slot의 소유권을 그대로 출력 값으로 이동한다. `clear`는 각 slot을 이동해 꺼낸 뒤 typed drop을 한 번 호출하고 List 길이를 0으로 만든다. 이 순서는 공유 원본을 바꾸지 않으며 이동한 slot을 이중 해제하지 않는다.

## Testing and Verification

[`language_mvs_value_semantics_e2e.rs`](../../../crates/avocet-cli/tests/language_mvs_value_semantics_e2e.rs)가 JIT, Debug, Release와 WASM의 결과를 확인한다.

## Implementation Status

[`uniqueness.rs`](../../../crates/avocet-mir/src/uniqueness.rs)가 명령을 넣고 [`jit_cow.rs`](../../../crates/avocet-codegen-cranelift/src/support/cow.rs)와 LLVM 하강이 런타임의 `avocet_cow_*`를 호출한다. WASM은 [`wasm_emit.rs`](../../../crates/avocet-codegen-mlir/src/wasm_emit.rs)가 모듈 안에 같은 규칙의 함수를 넣는다. `push`의 `make_unique`는 LLVM과 WASM이 [`lower/places.rs`](../../../crates/avocet-codegen-mlir/src/lower/places.rs)의 한 하강을 함께 쓴다.

## Related Documents

[객체 배치](object-layout.md) · [스택 승격](stack-promotion.md) · [FBIP](fbip.md)
