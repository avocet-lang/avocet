---
title: FBIP 메모리 재사용
id: DESIGN-MEM-003
type: design
status: active
implementation: verified
since: v0.1.0
last-reviewed: 2027-01-02
related: [DESIGN-MEM-002, DESIGN-MEM-001, DESIGN-MIR-001, RFC-0001]
---

# FBIP 메모리 재사용

## Overview

`return Node { val: node.val + 1, next: node.next }`처럼 객체 하나가 죽고 같은 타입의 객체가 생기면, 이전 메모리에 바뀐 필드만 덮어쓴다(Functional But In-Place).

## Algorithms

1. 같은 기본 블록에서 `drop(old)`과 같은 타입의 구조체 생성을 짝짓는다.
2. `drop(old)`을 재사용 토큰을 얻는 `drop_reuse(old)`로 바꾸고, 토큰에 따라 분기한다.
3. **빠른 경로.** `old`가 단독 소유이고 고정되지 않았으면 그 자리에 바뀐 필드만 쓴다. 할당, 해제, 유지되는 필드의 카운트 변경이 없다.
4. **복사 경로.** 공유되었거나 고정되었으면 유지되는 필드를 `dup`하고 새로 할당한다.

문자열 연결에서는 Perceus가 왼쪽의 소유 참조를 바로 다음 명령에서 해제하도록 한 경우 그 해제를 연결 연산으로 옮긴다. 오른쪽은 빌린다. 네이티브 런타임은 [객체 배치](object-layout.md#invariants)의 헤더와 용량 조건을 충족하면 왼쪽 버퍼 끝에 바이트를 쓴다. 공유·원자적·정적·고정된 문자열 또는 용량을 넘는 경우에는 새 문자열을 만들고 왼쪽 참조를 해제한다. 두 피연산자가 같은 문자열이면 원래 바이트를 결과의 뒷부분에 복사한 뒤 길이를 갱신한다. WASM은 같은 연결을 선형 메모리에 새로 만든다.

## Invariants

- `old`의 메모리를 다시 쓰기 전에 `old`를 읽는 모든 연산이 끝나야 한다. 메서드 호출의 수신 객체(`p.get(id)`의 `p`)와 그 필드로 접근하는 읽기, [검사의 피연산자](perceus.md#invariants)도 사용이다.
- [인라인 인자의 빌림](perceus.md#인라인-호출의-인자)을 읽는 명령도 원본을 읽는다. 재사용 검사는 그 빌림을 다른 빌림에 넘긴 경우까지 추적한다. 새 구조체의 초기값이 빌림을 읽을 때도 기존 저장소를 재사용하지 않는다.
- 재사용은 크기와 배치가 같은 타입 사이에서만 한다.
- 고정된 객체는 재사용하지 않는다.
- 두 경로의 결과 값은 같다. 차이는 할당 여부뿐이다.
- 옮겨 간 필드를 이전 객체의 소멸자가 다시 해제하지 않는다.
- `drop_reuse`가 반환하는 모든 non-null 재사용 토큰은 반환 시점에 이미 스레드 지역·단독 소유·비고정 헤더(`0`) 상태다. 인라인 빠른 경로는 헤더가 `0`임을 확인하고 그대로 반환하며, 런타임 느린 경로(`avocet_drop_reuse`·`avocet_drop_reuse_sized`)는 `SharedAtomic` 또는 디버그 플래그가 남아 있던 객체를 반환하기 전에 헤더를 `0`으로 초기화한다. 따라서 LLVM `alloc_at` 빠른 경로는 헤더를 다시 쓰지 않고 바뀐 필드만 덮어쓴다.

수신 객체의 사용을 빠뜨리면 풀에서 꺼낸 값을 읽는 도중에 메모리를 덮어쓴다. 0.1.1에서 이 결함을 고치고 아래 회귀 테스트를 추가했다.

## Testing and Verification

- 재사용 지점과 카운트 제거: [`crates/avocet-mir/tests`](../../../crates/avocet-mir/tests)
- 수신 객체의 생존: [`llvm_pools_and_maps_e2e.rs`](../../../crates/avocet-cli/tests/llvm_pools_and_maps_e2e.rs)의 `fbip_keeps_values_read_by_receiver_methods_alive`
- 문자열 연결: [런타임 할당·별칭·고정 주소 검사](../../../runtime/avocet-rt/tests/rt_collections_tests.rs)와 [JIT·Debug·LLVM 실행 검사](../../../crates/avocet-cli/tests/llvm_values_and_traps_e2e.rs)

## Implementation Status

[`fbip.rs`](../../../crates/avocet-mir/src/fbip.rs)에 구현되어 있고 두 네이티브 백엔드가 사용한다.

## Known Limitations

짝은 같은 기본 블록 안에서만, 구조체 사이에서만 찾는다.

## Related Documents

[Perceus](perceus.md) · [Copy-on-Write](copy-on-write.md) · [메모리 안전성 기준](../../quality/memory-safety.md)
