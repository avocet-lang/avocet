# Hotfix: 태스크 스코프 사이에 바꾼 리스트를 다시 넘기면 해제된 메모리를 읽음

상태: `completed` | 담당: `Claude` | 작성일: `2026-12-30` | 완료일: `2026-12-30`

심각도: `S1` | 대상: 커밋 `7f4668e`, Windows x86-64

## 문제

### 현재 동작

태스크에 넘겼던 문자열 리스트에 스코프가 끝난 뒤 새 문자열을 넣고 다시 태스크에 넘기면, 새 문자열의 참조 카운트가 스레드 사이에서 경합한다. 문자열이 일찍 해제되고 프로그램이 비정상 종료하거나 잘못된 값을 읽는다.

### 기대 동작

스폰할 때마다 넘기는 값 전체가 원자적 참조 카운트를 쓴다.

### 재현

케이스: [`testset/defects/list_update_between_scopes.avo`](../../../testset/defects/list_update_between_scopes.avo)

```avocet
struct Page {
    title: str
    tags: [str]
}

fn read(page: Page, times: i64) -> i64 {
    let mut kept: [str] = []
    let mut total = 0
    for i in 0..times {
        kept = [page.title]
        for j in 0..page.tags.len { kept.push(page.tags[j]) }
        total += kept.len
    }
    return total
}

async fn reader(page: Page, times: i64) -> i64 {
    return read(page, times)
}

async fn read_together(page: Page, times: i64) -> i64 {
    return await task.scope(|s| async {
        let a = s.spawn(|| reader(page, times))
        let b = s.spawn(|| reader(page, times))
        let c = s.spawn(|| reader(page, times))
        let d = s.spawn(|| reader(page, times))
        return await a + await b + await c + await d
    })
}

test "a list changes between task scopes" {
    let mut page = Page { title: "home", tags: [] }
    for i in 1..13 {
        page.title = "page {i}"
        page.tags.push("tag {i}")
        assert await read_together(page, 10000) == 40000 * (i + 1)
        assert page.tags[i - 1] == "tag {i}"
    }
}
```

케이스의 테스트 본문을 `main`으로 옮겨 실행한 결과다. 경합이므로 결과가 실행마다 다를 수 있다.

| 명령 | 결과 |
| --- | --- |
| `avocet build --release` 후 실행 | 세 번 모두 `misaligned pointer dereference`로 비정상 종료 |
| `avocet build` (Debug) 후 실행 | 여덟 번 모두 정상 종료 |
| 스폰할 때마다 새 리스트를 만든 프로그램의 Release | 네 번 모두 정상 종료 |

## 영향과 원인

- 영향받는 타깃: 네이티브 전체. 같은 런타임 함수를 쓴다. 비정상 종료는 Release에서만 관찰했다. WASM은 태스크를 지원하지 않는다.
- 원인: [`promote.rs`](../../../runtime/avocet-rt/src/promote.rs)의 `avocet_promote_list`가 이미 원자적인 리스트를 만나면 원소를 보지 않고 끝낸다. 원자적인 객체의 자식은 모두 원자적이라는 가정 때문이다. 스코프가 끝나도 리스트는 원자적인 채로 남고, 그 뒤의 `push`는 스레드 전용 문자열을 넣는다.
- 명세 근거: §7. `s.spawn(...)` 경계를 넘는 객체는 원자적 참조 카운트로 승격된다.

## 범위

### 포함

- 리스트 승격의 수정과 회귀 테스트. 레코드 필드에 든 리스트도 같은 함수를 쓴다.

### 제외

- 태스크가 캡처할 수 있는 타입의 확장. [옵션 캡처](../2026-12-26-task-scope-optional-captures.md)에서 다룬다.

## 관련 계약과 설계

- 명세: [압축 명세](../../spec/avocet-spec.md)
- 설계: [해제 계획](../../design/memory/release-plan.md)

## 수정 계획

1. [x] 리스트가 이미 원자적이어도 원소를 승격한다.
2. [x] 런타임 단위 테스트와 회귀 케이스를 추가한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 재현 사례 | `language_defect_cases_e2e`의 `list_update_between_scopes` | JIT, Debug, LLVM Release에서 기대 결과와 일치 | 통과 |
| 관련 회귀 | `rt_atomic_promote_stress_tests`의 `promoting_an_atomic_list_again_reaches_its_new_elements`를 포함한 승격 테스트 전체와 `async_task_scope_cancellation_e2e` | 모두 통과 | 통과 |

## 결과

옵션 캡처(30)를 조사하면서 승격 코드를 읽다가 발견했다. 원자적인 객체의 자식은 모두 원자적이라는 런타임의 가정이 틀렸다. 객체는 스코프가 끝난 뒤에도 원자적인 채로 남고, 제자리 갱신은 스레드 전용 값을 넣을 수 있다.

값을 넣을 때마다 그릇의 종류를 확인하는 방법도 있지만 모든 `push`와 필드 대입에 비용이 붙는다. 그래서 스폰할 때 원소를 다시 확인한다. 같은 문자열 리스트를 반복해서 스폰하면 스폰마다 원소 수에 비례하는 시간이 든다. 숫자 리스트는 전과 같다.

레코드의 필드는 이전에도 매번 확인했으므로 바꾸지 않았다.
