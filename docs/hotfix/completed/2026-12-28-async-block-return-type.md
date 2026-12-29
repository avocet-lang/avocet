# Hotfix: `async` 블록의 `return`을 바깥 함수의 타입으로 검사함

상태: `completed` | 담당: `Claude` | 작성일: `2026-12-28` | 완료일: `2026-12-29`

심각도: `S4` | 진단 항목: `ASY-2` | 대상: Avocet 0.1.7, Windows x86-64

## 문제

### 현재 동작

블록의 결과 타입이 바깥 함수와 다르면 `E4001`이다. 예제는 두 타입이 같아서 통과한다. 꼬리 식으로 쓰면 다른 타입도 통과한다.

### 기대 동작

`return`이 `async` 블록의 결과를 정한다.

### 재현

케이스: [`testset/defects/async_block_return_type.avo`](../../../testset/defects/async_block_return_type.avo)

```avocet
async fn measure(value: i64) -> i64 {
    await task.sleep_ms(1)
    return value * 2
}

async fn report(value: i64) -> str {
    let total = await task.scope(|s| async {
        let job = s.spawn(|| measure(value))
        return await job
    })
    return "total={total}"
}

test "an async block returns its own type" {
    assert await report(4) == "total=8"
}
```

```text
avocet test --offline testset/defects/async_block_return_type.avo
```

```text
error[E4001]: Type mismatch in return statement: expected 'str', found 'i64'.
  --> async_block_return_type.avo:9:16
   | return await job
   = expected 'str', found 'i64'
```

케이스의 테스트 본문을 `main`으로 옮겨 네이티브로 실행한 결과다.

| 명령 | 결과 |
| --- | --- |
| `avocet check` | E4001 |
| `avocet run` (Debug) | E4001 |

### 우회 방법

다음 코드는 같은 컴파일러에서 통과한다.

```avocet
async fn measure(value: i64) -> i64 {
    return value * 2
}

async fn report(value: i64) -> str {
    let total = await task.scope(|s| async {
        let job = s.spawn(|| measure(value))
        await job
    })
    return "total={total}"
}

test "workaround" {
    assert await report(4) == "total=8"
}
```

## 영향과 원인

- 영향받는 타깃: 위 표에서 확인한 네이티브 경로. LLVM Release는 확인하지 않았다. WASM은 확인하지 않았다.
- 원인 판단(가설): `crates/avocet-hir/src/lower.rs`가 `AsyncBlock` 본문을 바깥 함수의 반환 타입으로 검사하는 것으로 보인다. `test` 블록에서도 “function with no return type”으로 거부한다.
- 근거: 위 재현 결과. 소스에서 원인을 끝까지 추적하지는 않았다. 소스 경로는 Avocet 컴파일러 저장소 기준이다.
- 확인한 원인: `AsyncBlock`과 람다가 본문을 검사하는 동안 `BodyChecker.return_type`을 바꾸지 않는다.
- 명세 근거: §6.1: `task.scope(|s| async { ... return ... })`의 `return`은 블록의 결과다. 예제 `fetch_pair`도 이 형태를 쓴다.

## 범위

### 포함

- 위 증상의 수정과 회귀 케이스 통과.

### 제외

- 이 문서에 적지 않은 새 문법이나 의미론의 추가.

## 관련 계약과 설계

- 명세: [압축 명세](../../spec/avocet-spec.md)
- 기존 회귀 케이스: [`testset/defects/async_block_return_type.avo`](../../../testset/defects/async_block_return_type.avo)

## 수정 계획

1. [x] 가설로 적은 원인을 디버거나 중간 표현 출력으로 확인하고 다른 백엔드의 영향을 조사한다.
2. [x] `async` 블록에 들어갈 때 블록의 결과 타입을 새 반환 타입으로 두고, 나올 때 되돌린다. `?`의 전파 대상도 같은 규칙인지 확인한다.
3. [x] JIT, Debug, LLVM Release, WASM의 결과가 같은지 확인한다.
4. [x] 관련 문서와 이 계획의 결과를 갱신한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 재현 사례 | `language_defect_cases_e2e`의 `async_block_return_type` | JIT, Debug, LLVM Release에서 기대 결과와 일치 | 통과 |
| 관련 회귀 | `avocet-hir`의 `defect_rules_tests`, `language_defect_cases_e2e`의 `edges::closure_returns`, `edges::async_block_returns`, 이름이 `async`로 시작하는 CLI 테스트 전체 | 모두 통과 | 통과 |

## 결과

클로저와 `async` 블록의 본문이 감싼 함수의 반환 타입을 그대로 썼다. 이제 본문에 들어갈 때 열린 반환 타입을 두고, `return`과 `?`, 마지막 값에서 알게 된 부분을 채운 뒤 본문을 확정한다. `none`과 `Err(...)`처럼 일부만 알려 주는 `return`은 다른 `return`과 합친다. 끝까지 정해지지 않은 부분은 이전과 같이 감싼 함수의 타입에서 채우고, `task.timeout` 본문의 오류는 `str`이다.

같은 원인으로 거부되던 클로저도 함께 고쳤다. [`closure_returns.avo`](../../../crates/avocet-cli/tests/defect_edges/closure_returns.avo)는 네 백엔드에서, [`async_block_returns.avo`](../../../crates/avocet-cli/tests/defect_edges/async_block_returns.avo)는 `task`를 지원하지 않는 WASM을 뺀 네이티브에서 확인한다.
