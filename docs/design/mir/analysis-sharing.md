---
title: 패스 사이의 분석 결과 공유
id: DESIGN-MIR-006
type: design
status: active
implementation: verified
since: v0.1.7
last-reviewed: 2026-12-29
related: [DESIGN-MIR-001, DESIGN-MEM-002, DESIGN-MEM-003, DESIGN-MEM-005, DESIGN-CG-004]
---

# 패스 사이의 분석 결과 공유

## Overview

여러 패스가 같은 분석을 쓸 때 결과를 어디에 두고 언제 다시 계산하는지 정한다. [MIR 파이프라인](optimization-pipeline.md)의 패스와 두 백엔드에 적용한다.

## Goals and Non-goals

- 같은 근거에서 나온 결과는 한 번만 계산하고, 근거가 바뀌었을 때만 다시 계산한다.
- 낡은 결과를 쓰는 오류가 생길 수 없게 한다.
- 같은 분석을 패스마다 따로 정의하지 않는다.
- 모든 분석을 등록하고 패스가 보존 여부를 선언하는 LLVM 방식의 관리자는 두지 않는다. 이유는 [아래](#관리자를-두지-않는-이유)에 있다.

## Design Principles

분석의 근거에 따라 공유 범위가 다르다.

| 분석 | 근거 | 결과를 두는 곳 | 다시 계산하는 때 |
| --- | --- | --- | --- |
| 간선, 선행 블록, 지배자 트리, 순환 블록 | 종결자의 대상 블록 | 본문의 [`ControlFlowCache`](../../../crates/avocet-mir/src/control_flow.rs) | 간선이 지난 요청 때와 다를 때 |
| 생존 변수 | 모든 명령과 패스의 변수 표 | 패스의 지역 변수 | 본문이나 변수 표가 바뀔 때 |
| 호출 이름이 가리키는 함수, 매개변수의 성질 | 프로그램의 모든 함수 | 패스의 지역 변수 | 패스마다 |
| 지역 변수의 색인 | 지역 변수 목록 | [`MirCfgLocals`](../../../crates/avocet-mir/src/cfg_locals.rs) | 목록을 가변으로 빌린 뒤 |

패스는 대부분 명령을 넣거나 빼므로 명령에 기대는 결과는 다음 패스에서 쓸 수 없다. 블록 사이의 간선은 `fbip`가 재사용 분기를 넣을 때처럼 드물게 바뀌므로 패스를 넘어 남는다.

## Data Structures

- `ControlFlow`는 블록 수와 간선만 갖고 IR을 모른다. MIR 본문은 `MirCfgBody::control_flow()`로 얻고, MLIR 함수는 [`control_flow`](../../../crates/avocet-codegen-mlir/src/control_flow.rs)가 라벨을 블록 번호로 바꿔 만든다.
- 지배자 트리와 순환 블록은 `ControlFlow` 안에서 처음 요청할 때 계산한다.
- [`liveness::solve`](../../../crates/avocet-mir/src/liveness.rs)는 뒤에서 앞으로 푸는 고정점만 제공한다. 무엇을 읽고 쓰는지는 패스가 넘긴다.
- 명령이 읽는 장소는 `for_each_read_place`가 정의한다. 첨자 안의 장소도 포함한다. 호출 이름에 적힌 수신자는 여기에 없으므로 생존 분석이 따로 더한다.

## Algorithms

`MirCfgBody::control_flow()`는 저장한 결과의 간선을 현재 종결자와 차례로 비교한다. 같으면 저장한 결과를 주고, 다르면 새로 만들어 저장한다. 비교에는 메모리 할당이 없고 시간은 간선 수에 비례한다.

생존 분석은 마지막 블록부터 시작해, 진입 집합이 바뀐 블록의 선행 블록만 다시 본다.

[`perceus`](../memory/perceus.md)는 인라인 인자를 빌릴 수 있다고 가정하고 생존 분석을 한 번 한다. 기각한 인자가 없으면 그 결과를 그대로 쓰고, 있으면 변수 표가 바뀌었으므로 다시 계산한다. [`escape`](../memory/stack-promotion.md)는 본문을 고치기 전까지 결과 하나로 모든 질문에 답하고, 질문이 없으면 계산하지 않는다.

[`uniqueness`](../memory/copy-on-write.md)는 함수마다 리스트가 유일한 구간을 구하고, 함수 사이에서 진입 조건을 전달한다. 전달한 뒤 진입 조건이 달라진 함수만 다시 분석하고, 마지막 결과로 중복 검사를 지운다. 이름의 마지막 부분만 적은 호출은 색인으로 찾는다. 같은 이름으로 끝나는 함수가 둘 이상이면 찾지 못한 것으로 본다.

## Invariants

- 본문의 캐시에는 조회할 때 근거 전체를 다시 확인할 수 있는 결과만 둔다. 패스가 무효화를 알리는 방식은 쓰지 않는다. 알림을 빠뜨리면 잘못된 코드가 나오기 때문이다.
- 캐시는 본문의 값이 아니다. 동등 비교, 직렬화, 객체 캐시 키에 들어가지 않는다.
- MLIR 검증기는 항상 모듈에서 새로 계산한다. 패스와 결과를 공유하면 그 결과의 오류를 찾지 못한다.
- 패스는 선행 블록, 지배자, 순환을 직접 구하지 않고 `ControlFlow`에서 얻는다. 생존 분석은 읽는 장소를 직접 나열하지 않고 `for_each_read_place`를 쓴다.

## 관리자를 두지 않는 이유

LLVM의 Analysis Manager는 분석과 패스가 많을 때 값어치가 있다. Avocet에서 패스를 넘어 남는 본문 단위 분석은 `ControlFlow` 하나이고, 계산 시간은 컴파일의 1% 미만이다([측정](../../reports/benchmarks/analysis-sharing-windows.md)). 관리자를 도입하면 모든 패스의 형태가 바뀌고, 보존 선언이 틀릴 위험이 생긴다.

다음 중 하나가 생기면 다시 검토한다.

- 명령에 기대는 분석 하나를 두 패스 이상이 본문을 바꾸지 않고 이어서 쓴다.
- 함수 사이의 분석 결과 하나를 세 패스 이상이 쓴다.
- 공유할 수 있는 분석의 재계산이 MIR 단계 시간의 5%를 넘는다.

## Testing and Verification

- [`cfg_lookup_and_cycle_tests.rs`](../../../crates/avocet-mir/tests/cfg_lookup_and_cycle_tests.rs)가 명령만 바뀌면 결과를 재사용하고 간선이 바뀌면 다시 계산하는지, 캐시가 비교와 직렬화에 들어가지 않는지, 함수가 늘 때 시간이 비례하는지 확인한다.
- [`dominators.rs`](../../../crates/avocet-mir/src/dominators.rs)의 단위 테스트가 무작위 그래프에서 정의와 비교한다.
- [`liveness.rs`](../../../crates/avocet-mir/src/liveness.rs)와 [`live_vars.rs`](../../../crates/avocet-mir/src/escape/live_vars.rs)의 단위 테스트가 분기, 중첩 반복문, 첨자 안의 읽기, 이름으로 적힌 수신자를 확인한다.
- [`mvs_copy_on_write_tests.rs`](../../../crates/avocet-mir/tests/mvs_copy_on_write_tests.rs)의 `list_uniqueness_reaches_callees_through_several_calls`가 함수 사이의 유일성 전달을 확인한다.

## Implementation Status

위 표의 분석이 모두 구현되어 있다. `perceus`, `escape`, Cranelift의 값 슬롯, MLIR 하강·검증기·계약 최적화·경계 검사 제거·`scf` 반복문 변환이 `ControlFlow`를 쓴다.

## Known Limitations

`perceus`, `fbip`, `escape`, `uniqueness`는 호출 대상을 찾는 표를 각자 만든다. 표마다 키와 모호한 이름의 처리가 다르며, 만드는 시간은 짧다.

## Related Documents

[개발 계획과 검토 과정](../../workspace/analysis-manager.md) · [MIR 검사와 최적화 파이프라인](optimization-pipeline.md) · [LLVM Release](../codegen/llvm.md)
