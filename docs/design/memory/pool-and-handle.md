---
title: 풀과 핸들
id: DESIGN-MEM-007
type: design
status: active
implementation: verified
since: v0.1.0
last-reviewed: 2026-12-16
related: [ADR-0004, DESIGN-MEM-006, DESIGN-MEM-004, ARCH-MEM-001]
---

# 풀과 핸들

## Overview

`std.arena.Pool<T>`는 값을 연속된 슬롯에 저장하고 `Id<T>`로 가리킨다. 포인터 순환을 허용하지 않는 Avocet에서 그래프, 이중 연결 리스트, DOM 트리를 표현하는 방법이다. 풀 식별자를 ID에 넣은 이유와 대안은 [ADR-0004](../../adr/0004-pool-identity.md)에 있다.

## Data Structures

ID는 두 개의 64비트 워드다.

| 워드 | 내용 |
| --- | --- |
| 슬롯 워드 | `(세대 << 32) \| 인덱스`. 각각 `u32`다. |
| 풀 식별자 | 0이 아닌 `u64` |

풀은 식별자, 슬롯 배열, 빈 슬롯 목록을 가진다. 슬롯은 현재 세대와 값 또는 빈 상태를 저장하고, 세대는 1에서 시작한다.

## Invariants

- 풀을 새로 만들면 프로세스에서 사용한 적 없는 식별자를 받는다. 식별자는 1부터 증가하고 재사용하지 않는다. 다 쓰면 재사용하지 않고 트랩한다.
- 풀의 복사와 [Copy-on-Write](copy-on-write.md) 분기, `clear`, 슬롯 재사용은 식별자를 바꾸지 않는다.
- 값을 제거하면 슬롯의 세대가 올라가 이전 ID가 무효가 된다.
- ID의 비교와 해시는 두 워드를 모두 사용한다.
- 사용자 코드는 ID를 직접 만들 수 없다. `id.index`와 `id.generation`은 읽기 전용이고 풀 식별자는 공개하지 않는다.
- ID는 참조 카운팅 대상이 아니고 힙을 할당하지 않는다.

## Interfaces and Contracts

식별자, 세대, 범위 중 하나라도 맞지 않으면 다음을 반환한다.

| 연산 | 결과 |
| --- | --- |
| `get`, `remove` | `none` |
| `contains`, `set` | `false` |

## Error Handling and Edge Cases

풀을 복사하면 복사 전의 ID는 양쪽에서 유효하다. 복사본을 각각 고친 뒤 같은 인덱스와 세대로 발급한 ID는 서로 구별되지 않는다. 런타임은 이를 검출하지 않는다.

```text
let mut b = a          // a와 b는 식별자를 공유한다
let x = a.insert(1)    // 인덱스 3, 세대 1
let y = b.insert(2)    // 인덱스 3, 세대 1
b.get(x)               // 2: 값이 다르지만 유효한 ID로 처리된다
```

복사본 사이에서 복사 이후의 ID를 섞지 않아야 한다.

ID는 프로세스 밖에 저장하는 키가 아니다. 세대는 `u32`이므로 한 슬롯을 약 43억 번 재사용하면 값이 돌아온다.

## Backend-specific Considerations

| 백엔드 | ID 전달 |
| --- | --- |
| Cranelift | `i128` 값에 두 워드를 담는다. 정수 연산은 하지 않는다. |
| LLVM | 함수 경계에서 Cranelift와 같은 방식으로 맞춘다. [ABI 하강](../codegen/abi-lowering.md#두-워드-값) |
| WASM | 두 개의 `i64` |

## Performance Considerations

ID 저장 공간은 16바이트다. 조회에는 식별자 비교가 추가된다. 슬롯 순회의 캐시 효과는 [지역성 보고서](../../reports/benchmarks/week49-arena-cache-locality.md), 식별자 추가 후의 측정은 [Week 82 보고서](../../reports/release-validation/v0.1.0-week82-value-layout-backend-validation.md)에 있다.

## Testing and Verification

[`std_core_arena_e2e.rs`](../../../crates/avocet-cli/tests/std_core_arena_e2e.rs), [`std_arena_graph.avo`](../../../tests/ui/pass/std_arena_graph.avo), [`week97_llvm_pools_maps_e2e.rs`](../../../crates/avocet-cli/tests/week97_llvm_pools_maps_e2e.rs)와 런타임의 `arena` 테스트가 검사한다.

## Implementation Status

런타임([`arena.rs`](../../../runtime/avocet-rt/src/arena.rs))과 Cranelift, LLVM, WASM에 구현되어 있다.

## Known Limitations

클로저의 캡처 슬롯은 한 워드라서 `Id<T>`를 캡처할 수 없다. [함수 값](../codegen/function-values.md#known-limitations)

## Related Documents

[ADR-0004](../../adr/0004-pool-identity.md) · [Value Layout](value-layout.md) · [명세의 메모리 모델](../../spec/avocet-spec.ko.md#3-메모리-모델-및-배타적-접근-규칙-mvs--perceus)
