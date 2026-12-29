---
title: 탈출 분석과 스택 승격
id: DESIGN-MEM-005
type: design
status: active
implementation: verified
since: v0.1.0
last-reviewed: 2026-12-29
related: [DESIGN-MIR-001, DESIGN-MEM-002, DESIGN-MEM-004]
---

# 탈출 분석과 스택 승격

## Overview

함수 밖으로 나가지 않고 스택 슬롯 유효 기간 안에서만 참조되는 레코드와 짧은 리스트 리터럴을 스택에 둔다. 힙 할당과 참조 카운트가 없어진다.

## Algorithms

지역에서 만든 구조체(`StructInit`)와 리스트 리터럴(`ListInit`)의 탈출 분석은 두 단계로 수행한다.

### 1. 함수 간 파라미터 탈출 요약 (모듈 내 고정점)

[Perceus](perceus.md)의 `ParamOwnership::Borrowed`는 호출 규약일 뿐 비탈출(no-escape)을 뜻하지 않는다. 호출 대상이 `Borrowed` 인자를 `dup`해 `mut` 매개변수, 반환값, 외부 상태, 클로저 등에 보관할 수 있기 때문이다.

따라서 본문이 현재 `MirProgram`에 있는 함수·메서드마다 고정점 분석으로 각 매개변수의 탈출 가능 여부(`param_escapes`)를 계산한다.

- `Owned`·`MutRef` 매개변수와 본문이 없거나 호출 대상을 확정할 수 없는 함수·메서드의 매개변수는 탈출 가능으로 둔다.
- 단축 메서드 이름(`.method`)은 수신자 타입으로 구체 메서드(`Type::method`)를 먼저 해소하고, 대상을 유일하게 특정할 수 없으면 등록 순서와 무관하게 탈출 가능으로 둔다.
- 매개변수에서 복사, RC 필드·원소 읽기, `??`, 중첩 복합 객체 초기화 등으로 전이적으로 도달 가능한 값이 아래 중 하나에 쓰이면 그 매개변수를 탈출 가능으로 표시한다.
  - 반환값(`ReturnSlot` 대입 또는 `Return` 피연산자, 스칼라 필드·원소 읽기 결과는 제외)
  - `mut` 매개변수나 힙 객체·변경 내장 메서드(`push`, `insert`, `set`, `remove` 등)에 저장
  - `AllocAt`, `TupleInit`, `MapInit`, `DropReuse`, `PromoteAtomic`, `FfiPin`, 클로저(`Lambda`), 비동기 작업(`AsyncSpawn`), `ListMove`에 유입
  - 본문이 없는 외부·동적 호출이나, `param_escapes`가 참인 같은 모듈 호출의 매개변수로 전달
- 재귀·상호 재귀를 포함해 `false -> true` 단조 격자 위에서 변화가 없을 때까지 반복한다.

### 2. 함수 내 탈출 및 슬롯 수명 판정

지역에서 만든 `StructInit`과 `ListInit`이 다음 중 하나에 해당하면 탈출로 보고 힙에 둔다.

- 반환하거나 다른 힙 값에 저장한다.
- 위 요약에서 비탈출이 증명되지 않은 호출 매개변수에 넘긴다.
- 스레드 경계에서 승격되거나 FFI에 고정된다.
- 리스트나 풀을 바꾸는 내장 메서드(`push`, `insert`, `pop`, `remove`, `clear`, `set`)의 수신자이거나, 수신자가 그 값의 필드나 원소다(`b.items.push(v)`).
- 제자리 갱신과 공유가 동시에 일어난다.
- 중첩 필드·원소의 대입이나 복합 대입을 담는 루트다(`xs[0].n = 1`). COW가 중간 자식을 힙 복사본으로 교체할 수 있으므로 컨테이너가 그 자식을 소유하고 해제해야 한다.
- CFG 사이클(루프) 안의 할당 지점에서, 해당 할당과 별칭·포함 관계에 있는 값이 그 할당 지점 실행 직전(`live_in`)에 살아 있어 스택 슬롯 재사용 이후까지 이전 반복의 참조가 유지될 수 있다. callee에 이름으로 적힌 내장 메서드의 수신자(`xs.contains(v)`)도 사용으로 센다. 첨자 안에서 읽는 변수도 센다(`xs[ys[0]]`의 `ys`). 사이클 안의 블록은 [`ControlFlow::blocks_on_cycles`](../../../crates/avocet-mir/src/control_flow.rs)가 강연결 요소를 한 번 구해 모두 찾는다.
- 비동기 본문에서 해당 할당이나 그 별칭, 그 값을 담은 값이 중단 지점 직후에 살아 있다. 중단하면 poll 함수가 반환해 슬롯이 사라지고, 코루틴 프레임에는 슬롯의 주소만 남는다.

중단 지점은 `task.sleep_ms` 호출뿐이다. `await`는 호출한 스레드에서 하위 태스크의 poll을 끝까지 돌리므로 poll 함수가 반환하지 않는다. 스택 승격과 [인라인 인자의 빌림](perceus.md#인라인-호출의-인자)은 [공통 MIR의 `is_suspension_point`](../../../crates/avocet-mir/src/cfg.rs)를 사용한다.

중단을 넘지 않는 값은 비동기 본문에서도 스택에 둔다. 중단 전에 마지막으로 쓰였거나 중단 뒤에 만든 값은 한 번의 poll 안에서만 읽히며, 다시 들어온 poll은 그 슬롯을 읽지 않고 새로 쓴다. 반복문 안에 중단이 있어도 같다. 비동기 본문의 승격을 모두 막으면 판정은 더 간단하지만, 이미 있는 생존 분석으로 구분할 수 있는 값까지 힙에 두게 된다.

슬롯 수명은 여기서만 판정한다. 백엔드는 할당 지점마다 슬롯 하나를 재사용하며 다시 검사하지 않는다. 같은 반복 안이라면 다른 기본 블록에서 읽어도 스택에 둔다.

Perceus가 빌림으로 결정한 인라인 인자는 같은 CFG에 원본이 있다. 기존 복사·투영 관계로 원본의 탈출 여부와 슬롯 수명을 검사한다.

탈출하지 않으면 스택 초기화(`StackStructInit` / `StackListInit`)로 바꾸고 그 값의 `dup`과 `drop`을 지운다. 리스트는 기본 16개, Release 설정에서 64개 원소까지 승격한다.

## Invariants

- **스택 슬롯 유효 수명:** 스택 승격된 객체에 대한 모든 참조와 접근은 해당 객체의 스택 슬롯이 유효한 기간 안에서만 허용되어야 한다. 참조가 함수 프레임의 종료(비동기 본문의 중단 포함) 또는 스택 슬롯의 재사용 이후까지 유지될 가능성이 있다면 스택 승격을 허용하지 않는다.
- **보수적 기본값:** 확실하지 않으면 힙에 둔다. 호출 규약(`Borrowed`)만으로 비탈출을 가정하지 않으며, 호출 대상이나 메서드 해소가 불확실하면 탈출 가능으로 본다.
- 스택에 둔 값은 다른 바인딩과 공유하면서 제자리 갱신하지 않으므로 [`make_unique`](copy-on-write.md)가 필요 없다.
- 스택 객체의 헤더는 단독 소유를 뜻하는 `0`이 아니다(`StaticConst`). 스택 값이 다른 값에 담긴 뒤 그쪽에서 `make_unique`를 거치면 복사 경로로 간다. WASM은 스택 객체를 선형 메모리의 [프레임 스택](../codegen/wasm.md#wasm-공통-메모리-관리)에 두고 음수 헤더(`STATIC_HEADER`)로 표시한다.
- 스택 객체는 필드와 원소를 해제하지 않는다. 고치면서 힙 복사본을 담게 될 객체는 힙에 둔다.
- 해제할 자식이 있는 값을 승격하면 자식의 해제 코드를 유지해야 한다.

## Testing and Verification

[`crates/avocet-mir/tests/escape_analysis_tests.rs`](../../../crates/avocet-mir/tests/escape_analysis_tests.rs)가 승격 여부와 파라미터 탈출·슬롯 재사용·동명 메서드 순서 독립성을, 엄격 할당 감사가 자식 누수를 검사한다. [반복문 분기 읽기 회귀](../../../crates/avocet-cli/tests/memory_loop_stack_branch_reads_e2e.rs)는 같은 반복의 여러 블록에서 읽는 값과 다음 반복에 남는 값을 네 실행 경로에서 비교한다. [비동기 스택 값 회귀](../../../crates/avocet-cli/tests/async_stack_values_e2e.rs)는 중단 뒤의 읽기·쓰기, 반복문, 태스크 본문과 취소를 네이티브 세 경로와 할당 감사로 확인한다. [원소 복합 대입 회귀](../../../crates/avocet-cli/tests/language_element_compound_assignment_e2e.rs)는 공유 리스트와 그 안의 공유 Record를 검사한다. 호출 결과로 반환되는 리스트를 스택에 둔 결함은 0.1.1에서 고치고 회귀로 고정했다.

## Implementation Status

[`escape.rs`](../../../crates/avocet-mir/src/escape.rs)에 구현되어 있다. 함수 간 파라미터 탈출 요약과 스택 슬롯 유효 수명 검사는 [2026-12-26 핫픽스](../../hotfix/completed/2026-12-26-escape-analysis-borrowed-call-args.md)에서 반영·검증했다.

## Related Documents

[최적화 파이프라인](../mir/optimization-pipeline.md) · [Perceus](perceus.md)
