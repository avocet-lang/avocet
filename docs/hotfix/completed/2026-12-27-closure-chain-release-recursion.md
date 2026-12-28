# Hotfix: 긴 클로저 사슬을 해제할 때 스택이 넘침

상태: `completed` | 담당: `에이전트` | 작성일: `2026-12-27` | 완료일: `2026-12-28`

## 문제

### 현재 동작

클로저가 다른 클로저를 캡처한 사슬이 길면, 네이티브 프로그램(JIT, Debug, LLVM Release)이 마지막 참조를 해제하다가 스택 오버플로로 비정상 종료한다. 클로저를 호출하지 않아도 종료한다.

### 기대 동작

사슬의 길이와 관계없이 일정한 스택 깊이로 해제하고 프로그램이 정상 종료한다. 캡처한 값은 각각 한 번만 해제한다.

### 재현

```avocet
pub fn main() {
    let mut f: fn(i64) -> i64 = |x: i64| x
    for i in 0..5000 {
        let g = f
        f = |x: i64| g(x) + 1
    }
    println("built")
}
```

`avocet build`와 `avocet build --release`로 만든 실행 파일이 모두 `thread 'main' has overflowed its stack`으로 끝난다. 2026-12-27에 Windows x86-64의 기본 메인 스택에서 관찰한 결과는 다음과 같다.

| 사슬 | 단계 | Debug | LLVM Release |
| --- | --- | --- | --- |
| 클로저가 클로저를 직접 캡처 | 1,500 이하 | 정상 | 정상 |
| 〃 | 1,800 | 오버플로 | 정상 |
| 〃 | 2,000 이상 | 오버플로 | 오버플로 |
| 클로저를 담은 리스트 `[f]`를 캡처 | 200,000 | 오버플로 | 오버플로 |
| 클로저를 담은 맵 `{"k": f}`를 캡처 | 200,000 | 오버플로 | 오버플로 |
| 클로저를 담은 튜플, `Option`, 레코드를 캡처 | 200,000 | 정상 | 정상 |
| 클로저가 없는 재귀 레코드(`Node?`, `[Tree]`, `{str: M}`) | 200,000 | 정상 | 정상 |

JIT(`avocet run`)는 직접 캡처한 200,000단계에서 같은 오류를 확인했다. WASM은 직접 캡처한 200,000단계를 정상 해제한다.

## 영향과 원인

- 영향받는 사용자·기능·타깃: 클로저를 반복해서 감싸는 프로그램(미들웨어, 콜백 조합 등). 네이티브 백엔드 전체. 스택이 작은 스레드에서는 더 짧은 사슬에서도 넘칠 수 있다(미확인).
- 원인 판단: [`avocet_closure_drop`](../../../runtime/avocet-rt/src/values.rs)이 `avocet_drop_with_dtor`로 `drop_captures`를 바로 호출한다. 캡처한 값이 클로저이면 그 `drop_at`이 다시 `avocet_closure_drop`을 불러 단계마다 스택을 쓴다. 다른 재귀 구조가 쓰는 [지연 해제](../../design/memory/deferred-drop.md) 작업 목록을 거치지 않는다.
- 근거: 위 표와 런타임 소스. 튜플, `Option`, 레코드가 끼면 그 상자의 해제가 작업 목록에 들어가 사슬이 끊긴다. 리스트와 맵은 요소의 `drop_at`을 바로 호출하므로 클로저와 번갈아 재귀한다. 각 경로의 호출 순서를 디버거로 확인하지는 않았다.
- 명세상 제한인지 구현 결함인지: 구현 결함. 지연 해제 설계의 불변식 "해제에 쓰는 호출 스택의 깊이는 구조의 깊이와 관계없이 일정하다"를 어긴다.
- 발견 경위: [WASM 함수 값](2026-12-26-wasm-function-values.md)을 검토하면서 네 백엔드를 비교하다 발견했다. 그 변경 이전 컴파일러에서도 재현된다.

## 범위

### 포함

- 네이티브 런타임의 클로저 해제를 일정한 스택 깊이로 만들기.
- 클로저 사이에 리스트, 맵, 풀, 튜플, 레코드, enum, `Option`, `Result`가 끼는 사슬의 확인.

### 제외

- 긴 사슬을 **호출**할 때의 스택 사용. 사용자 함수의 재귀 호출과 같으며 이 결함과 별개다.
- WASM 런타임. 이미 작업 목록으로 해제한다.

## 관련 계약과 설계

- 설계: [지연 해제](../../design/memory/deferred-drop.md), [함수 값](../../design/codegen/function-values.md), [ReleasePlan](../../design/memory/release-plan.md)
- 고정된 객체: [FFI의 고정](../../design/runtime/ffi.md#고정pin). 고정된 클로저와 캡처는 마지막 고정 해제까지 보류해야 한다.
- 기존 회귀 테스트·사례: `values.rs`의 `closure_env_tests`, `arena.rs`의 `reentrancy_tests`(중첩 풀을 256 KiB 스택에서 해제), [`rt_pin_release_tests.rs`](../../../runtime/avocet-rt/tests/rt_pin_release_tests.rs)
- 장기적으로 다음 불변식이 모든 힙 객체에 적용되어야 한다: 객체의 소유권 구조가 아무리 깊더라도, 메모리 해제에 필요한 호출 스택 깊이는 일정해야 한다.

## 수정 계획

1. [x] 클로저, 리스트, 맵, 풀의 해제 함수가 해제 도중에 서로를 부르는 경로를 모두 적고, 작업 목록을 거치지 않는 경로를 확인한다.
2. [x] 클로저 해제를 지연 해제 작업 목록에 연결할 방법을 정해 지연 해제 설계에 먼저 적는다. 고정, 해제 순서, 해제 도중의 재진입, 짧은 클로저의 해제 비용을 함께 검토한다.
3. [x] 수정하고 런타임 단위 테스트와 종단 간 테스트를 추가한다.
4. [x] JIT, Debug, LLVM Release, WASM의 결과를 비교하고 관련 문서를 갱신한다.
5. [x] 클로저만을 위한 별도의 지연 해제 시스템을 만드는 것보다는 기존의 공통 지연 해제 시스템에 클로저를 통합하는 방식을 검토한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 재현 사례 | `memory_closure_chain_release_e2e` (200,000단계 직접 사슬, 리스트만·맵만 낀 사슬. JIT·Debug·엄격 Release·WASM) | 모두 정상 종료 | 통과. 수정 전 Debug에서는 두 프로그램 모두 스택이 넘침 |
| 섞인 사슬 | `memory_closure_chain_release_e2e` (리스트·중첩 리스트·맵·풀·튜플·레코드·enum·`Option`·`Result` 200,000단계) | 모두 정상 종료 | 통과. 상자가 재귀를 끊으므로 수정 전에도 통과함 |
| 스택 깊이 | `avocet-rt` 단위 테스트 `closure_deferred_drop_tests`·`arena::reentrancy_tests` (100,000단계, 256 KiB 스택) | 정상 종료 | 통과 |
| 소유권 | `AVOCET_STRICT_ALLOC_AUDIT=1` 및 런타임 `AuditScope`·고정·공유 중간 클로저·재진입·스레드 간 해제 테스트 | 누수와 이중 해제 없음 | 통과 |
| 성능 | `tests/benchmarks/value_storage/measure_release_pair.py` 수정 전후 비교 | 의미 있는 저하 없음 | 짧은 클로저의 생성·해제 +1~4%, 호출 변화 없음(아래 참고) |
| 문서 검사 | `python tools/check-docs.py` | 문제 0건 | 통과 |

## 위험과 복구

- 회귀 가능성이 있는 영역: 고정된 클로저의 해제 시점, 해제 도중에 부르는 해제 함수의 재진입, 짧은 클로저의 해제 성능.
- 실패 시 복구: 런타임 변경을 되돌린다. 기존 동작은 짧은 사슬에서 올바르다.

## 결과

### 해제 경로 조사 결과

- 기존에 공통 작업 목록을 거치지 않고 자식 소멸자를 스택에서 직접 부르던 경로 5곳을 식별했다: `avocet_closure_drop`, `avocet_map_drop_v1`, `avocet_arena_drop`(풀 자체를 목록에 넣지 않음), `avocet_list_drop_closures`, `avocet_list_drop_with_drop_at`(요소 `drop_at`을 스택에서 직접 호출).
- `avocet_list_drop_boxed`·`avocet_list_drop_sized`는 요소를 `avocet_enqueue_deferred_child`로 넣고 `avocet_drain_deferred`를 호출하며, 리프 리스트(`avocet_list_drop`, `avocet_list_drop_str`, `avocet_list_drop_lists`, `avocet_list_drop_str_pairs`, `avocet_list_drop_optional_str_lists`)는 깊이가 최대 2로 유계다.

### 변경 사항

- 설계 먼저 갱신: [지연 해제](../../design/memory/deferred-drop.md)에 단일 공통 작업 목록 통합, `DeferredCounters` 빠른 경로, 해제 순서, 재진입, 고정, 스레드 간 해제 규칙을 기록했다. [함수 값](../../design/codegen/function-values.md)의 제한과 검증 절을 갱신했다.
- 공통 작업 목록 통합 및 짧은 클로저 빠른 경로:
  - [`deferred.rs`](../../../runtime/avocet-rt/src/deferred.rs): 스레드별 카운터(`draining`, `pending`, `enqueued_total`, `reclaimed_total`, `max_queue_len`)를 `DeferredCounters` 한 구조체로 통합하고, `pending == 0`이면 `DEFERRED_FREE_LIST`(`RefCell`)를 건드리지 않는 빠른 경로와 `DeferredAction::DropAtList` 항목, `drop_deferred_inline`·`release_dead_object`·`release_dead_drop_at_list` 내부 진입점을 추가했다.
  - [`values.rs`](../../../runtime/avocet-rt/src/values.rs): `avocet_closure_drop`은 다른 객체를 소유할 수 있는 캡처가 있을 때만 `release_dead_object(..., Some(drop_captures))`로 작업 목록을 거치고, 나머지는 바로 해제한다. `avocet_map_drop_v1`은 값 `drop_at`이 있는 맵을 `drop_deferred_inline`으로 통합했다.
  - [`arena.rs`](../../../runtime/avocet-rt/src/arena.rs): `avocet_arena_drop`은 요소 `drop_at`이 있는 풀을 `drop_deferred_inline`으로 통합하고 `reentrancy_tests`에 직접 중첩 풀 100,000단계 256 KiB 테스트를 추가했다.
  - [`collections.rs`](../../../runtime/avocet-rt/src/collections.rs): `avocet_list_drop_closures`를 `drop_deferred_inline`으로, `avocet_list_drop_with_drop_at`의 `release_list`를 `release_dead_drop_at_list`로 통합했다.
- 테스트 추가:
  - [`values.rs`](../../../runtime/avocet-rt/src/values.rs)의 `closure_deferred_drop_tests`: 100,000단계 클로저 사슬(256 KiB 스택), 100,000단계 섞인 사슬(클로저·리스트·중첩 리스트·맵·풀·상자, 256 KiB 스택), 100,000단계 직접 맵·`drop_at` 리스트 사슬(256 KiB 스택), 고정된 클로저·캡처·중간 클로저, 해제 도중 재진입(중첩 `drain`·임시 클로저 생성·해제·보류 해제), 공유 중간 클로저와 다이아몬드 DAG, 스레드 간 승격·고정 해제.
  - [`memory_closure_chain_release_e2e.rs`](../../../crates/avocet-cli/tests/memory_closure_chain_release_e2e.rs): 200,000단계의 직접 사슬, 리스트나 맵만 낀 사슬, 섞인 사슬(공유 중간 클로저 포함)을 JIT(`AVOCET_STRICT_ALLOC_AUDIT=1`)·Debug·엄격 LLVM Release·WASM(`AVOCET_WASM_HEAP_STATS=1`)에서 검증하고, 200,000단계 고정 클로저 사슬을 네이티브 백엔드에서 검증.

### 성능

Windows x86-64에서 수정 전 커밋 `9db4320`과 짝지어 비교했다. 클로저는 15회씩 두 번, 나머지는 5회 측정했다(`pool_msg`는 25회).

| 벤치마크 | Release | Debug |
| --- | --- | --- |
| `closure_call` | +0.2% | -0.4% |
| `closure_make` | +2.2~3.0% | +2.4~2.5% |
| `closure_make_str` | +1.1~2.0% | +1.0~2.3% |
| `list_nested` | +2.2% | +2.1% |
| `list_str` | +1.0% | -0.1% |
| `pool_msg` | +2.5% | +2.5% |
| 나머지 풀 4종 | -4.0~+0.5% | -0.6~+1.1% |

처음에는 모든 클로저가 작업 목록을 거쳐 `closure_make`와 `closure_make_str`이 4~7% 느렸다. 사슬을 만들 수 없는 캡처만 있으면 바로 해제하도록 바꿔 줄였다. 남은 차이는 캡처를 검사하는 비용이며 클로저 하나당 1ns 미만이다.

이후 관련 범위의 회귀를 통과했다. [회귀 검증](../../reports/release-validation/0.1.8-hotfix-regression-2.md)
