# Hotfix: `TaskScope`를 받은 함수에서 태스크를 만들 수 없음

상태: `completed` | 담당: `Claude` | 작성일: `2026-12-28` | 완료일: `2026-12-30`

심각도: `S4` | 진단 항목: `IMP-9` | 대상: Avocet 0.1.7, Windows x86-64

## 문제

### 현재 동작

`TaskScope` 매개변수로 `s.spawn(...)`을 호출하면 `E2044`(`task.scope` 밖의 호출)로 거부한다. `s.cancel()`은 통과한다. 매개변수로 넘길 수 있어도 태스크를 만들 수 없다.

### 기대 동작

호출한 쪽의 스코프에 태스크를 만든다.

### 재현

케이스: [`testset/defects/scope_parameter_spawn.avo`](../../../testset/defects/scope_parameter_spawn.avo)

```avocet
async fn double(n: i64) -> i64 {
    return n * 2
}

async fn sum_doubles(s: TaskScope, a: i64, b: i64) -> i64 {
    let left = s.spawn(|| double(a))
    let right = s.spawn(|| double(b))
    return await left + await right
}

test "a helper spawns in the scope it receives" {
    let total = await task.scope(|s| sum_doubles(s, 2, 3))
    assert total == 10
}
```

```text
avocet test --offline testset/defects/scope_parameter_spawn.avo
```

```text
error[E2044]: Cannot call 'spawn' outside 'task.scope(|s| ...)' (orphan tasks are forbidden).
  --> scope_parameter_spawn.avo:6:16
   | let left = s.spawn(|| double(a))
   = orphan task spawn outside 'task.scope'
error[E2044]: Cannot call 'spawn' outside 'task.scope(|s| ...)' (orphan tasks are forbidden).
  --> scope_parameter_spawn.avo:7:17
   | let right = s.spawn(|| double(b))
   = orphan task spawn outside 'task.scope'
```

`run`은 케이스의 테스트 본문을 `main`으로 옮겨 실행한 결과다.

| 명령 | 결과 |
| --- | --- |
| `avocet check` | `E2044` |
| `avocet test` (JIT) | `E2044` |
| `avocet run` (Debug) | `E2044` |
| `avocet test`, 소스 `569390a` 빌드 | `E2044` |

### 우회 방법

다음 코드는 같은 컴파일러에서 통과한다.

```avocet
async fn double(n: i64) -> i64 {
    return n * 2
}

async fn sum_doubles(a: i64, b: i64) -> i64 {
    return await task.scope(|s| async {
        let left = s.spawn(|| double(a))
        let right = s.spawn(|| double(b))
        await left + await right
    })
}

test "workaround" {
    assert await sum_doubles(2, 3) == 10
}
```

## 영향과 원인

- 영향받는 타깃: 위 표에서 확인한 네이티브 경로. LLVM Release는 확인하지 않았다. WASM은 확인하지 않았다.
- 원인 판단(확인): `crates/avocet-mir/src/async_lower.rs`의 검사가 같은 함수 안에 열린 `task.scope` 클로저가 있는지만 본다. 수신자가 매개변수로 받은 `TaskScope`인 경우를 구분하지 않는다.
- 근거: 위 재현 결과와 컴파일러 소스. 소스 경로는 Avocet 컴파일러 저장소의 커밋 `569390a` 기준이다.
- 명세 근거: §3 규칙 8: “`TaskHandle<T>` and `TaskScope` are valid only as plain locals and parameters”. §6.1은 `task.scope(|s| f(s))`를 허용하는 형식으로 든다.

## 범위

### 포함

- 위 증상의 수정과 회귀 케이스 통과.

### 제외

- 이 문서에 적지 않은 새 문법이나 의미론의 추가.

## 관련 계약과 설계

- 명세: [압축 명세](../../spec/avocet-spec.md)
- 기존 회귀 케이스: [`testset/defects/scope_parameter_spawn.avo`](../../../testset/defects/scope_parameter_spawn.avo)

## 수정 계획

1. [x] 원인이 소스와 일치하는지 다시 확인하고 다른 백엔드의 영향을 조사한다.
2. [x] `TaskScope` 매개변수를 유효한 스코프로 인정하고, 만든 핸들이 함수를 벗어나지 못하는 기존 규칙을 유지한다.
3. [x] JIT, Debug, LLVM Release, WASM의 결과가 같은지 확인한다.
4. [x] 관련 문서와 이 계획의 결과를 갱신한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 재현 사례 | `language_defect_cases_e2e`의 `scope_parameter_spawn` | JIT, Debug, LLVM Release에서 기대 결과와 일치 | 통과 |
| 관련 회귀 | `avocet-mir`의 `async_state_machine_tests`, `language_defect_cases_e2e`의 `edges::scope_parameters`(네이티브) | 모두 통과 | 통과 |
| 관련 회귀 | `avocet-mir`의 전체 테스트, `avocet-cli`에서 이름에 `async`, `task`, `scope`가 있는 테스트 | 모두 통과 | 통과 |
| 관련 회귀 | 엄격 할당 감사(`AVOCET_STRICT_ALLOC_AUDIT=1`)로 `edges::scope_parameters`의 본문을 20회 반복(Debug, LLVM Release) | 모두 통과 | 통과 |

## 결과

문서에 적은 원인이 맞았다. 검사는 같은 함수에 `task.scope` 클로저가 열려 있는지만 보았다. `TaskScope` 값은 그 클로저의 매개변수에서만 나오고, 저장·반환·바깥 변수 대입이 모두 금지되어 있다. 따라서 값을 받은 함수는 언제나 살아 있는 스코프를 쓴다. 이 검사를 없앴다.

대신 도우미 함수가 만든 핸들이 빠져나갈 수 있는 두 경로를 막았다. `mut TaskHandle<T>`나 `mut TaskScope` 매개변수에 대입하는 경우와 클로저에서 반환하는 경우다. 앞의 것은 안쪽 스코프의 핸들을 바깥 변수에 남길 수 있다.

안쪽 `task.scope`에서 바깥 스코프나 그 핸들을 쓰면 위치 없는 내부 오류로 빌드가 실패했다. 안쪽 스코프는 바깥 스코프보다 먼저 끝나므로 캡처를 허용했다. `s.spawn`과 `task.timeout`에 넘긴 클로저의 캡처 제한은 그대로다.

`fn(TaskScope) -> i64` 타입의 함수 값은 네이티브 호출 규약이 아직 지원하지 않는다. `check`가 `E4017`로 알리며 이번에 바꾸지 않았다. WASM은 태스크를 지원하지 않는다.
