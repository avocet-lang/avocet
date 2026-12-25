---
title: 탈출 분석과 스택 승격
id: DESIGN-MEM-005
type: design
status: active
implementation: verified
since: v0.1.0
last-reviewed: 2026-12-16
related: [DESIGN-MIR-001, DESIGN-MEM-002, DESIGN-MEM-004]
---

# 탈출 분석과 스택 승격

## Overview

함수 밖으로 나가지 않는 레코드와 짧은 리스트 리터럴을 스택에 둔다. 헤더, 할당, 참조 카운트가 모두 없어진다.

## Algorithms

지역에서 만든 구조체(`StructInit`)와 리스트 리터럴(`ListInit`)이 다음 중 하나에 해당하면 탈출로 본다.

- 반환하거나 다른 힙 값에 저장한다.
- 소유하는 매개변수나 값을 보관할 수 있는 호출에 넘긴다. 호출 결과를 반환하는 경우도 포함한다.
- 스레드 경계에서 승격된다.
- 리스트나 풀을 바꾸는 내장 메서드(`push`, `insert`, `pop`, `remove`, `clear`, `set`)의 수신자이거나, 수신자가 그 값의 필드나 원소다(`b.items.push(v)`).

탈출하지 않으면 스택 초기화로 바꾸고 그 값의 `dup`과 `drop`을 지운다. 리스트는 기본 16개, Release 설정에서 64개 원소까지 승격한다.

## Invariants

- 스택 값의 주소는 만든 함수보다 오래 살지 않는다.
- 확실하지 않으면 힙에 둔다.
- 스택에 둔 값은 다른 바인딩과 공유하지 않으므로 [`make_unique`](copy-on-write.md)가 필요 없다.
- 스택 객체의 헤더는 단독 소유를 뜻하는 `0`이 아니다. 스택 값이 다른 값에 담긴 뒤 그쪽에서 고치면 `make_unique`가 복사하게 한다. WASM은 스택 객체를 선형 메모리의 [프레임 스택](../codegen/wasm.md#wasm-공통-메모리-관리)에 두고 음수 헤더(`STATIC_HEADER`)로 표시한다.
- 스택 객체는 필드와 원소를 해제하지 않는다. 고치면서 힙 복사본을 담게 될 객체는 힙에 둔다.
- 해제할 자식이 있는 값을 승격하면 자식의 해제 코드를 유지해야 한다.

## Testing and Verification

[`crates/avocet-mir/tests`](../../../crates/avocet-mir/tests)가 승격 여부를, 엄격 할당 감사가 자식 누수를 검사한다. 호출 결과로 반환되는 리스트를 스택에 둔 결함은 0.1.1에서 고치고 회귀로 고정했다.

## Implementation Status

[`escape.rs`](../../../crates/avocet-mir/src/escape.rs)에 구현되어 있다.

## Related Documents

[최적화 파이프라인](../mir/optimization-pipeline.md) · [Perceus](perceus.md)
