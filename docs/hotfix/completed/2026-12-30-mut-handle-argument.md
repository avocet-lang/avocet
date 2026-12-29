# Hotfix: Debug 빌드에서 `mut`로 넘긴 `Id<T>`가 잘못된 값이 됨

상태: `completed` | 담당: `Claude` | 작성일: `2026-12-30` | 완료일: `2026-12-30`

심각도: `S1` | 대상: 커밋 `158a08c`, Windows x86-64

## 문제

### 현재 동작

`Id<T>`나 `Id<T>?`를 `mut` 매개변수로 넘기면 호출한 뒤 변수에 잘못된 핸들이 들어 있다. 진단이 없고 프로그램이 계속 실행된다. `avocet test`와 Debug 빌드에서 나타난다.

### 기대 동작

호출한 함수가 넣은 핸들이 변수에 남는다.

### 재현

케이스: [`testset/defects/mut_handle_argument.avo`](../../../testset/defects/mut_handle_argument.avo)

```avocet
use std.arena as arena

struct Node {
    value: i64
}

struct Link {
    at: arena.Id<Node>
}

fn swap(x: mut arena.Id<Node>, y: mut arena.Id<Node>) {
    let first = x
    x = y
    y = first
}

fn clear(x: mut arena.Id<Node>?) { x = none }

test "handles passed by mut" {
    let mut pool = arena.Pool.new<Node>()
    let a = pool.insert(Node { value: 1 })
    let b = pool.insert(Node { value: 2 })
    let mut p = a
    let mut q = b
    swap(p, q)
    assert p == b and q == a
    let mut link = Link { at: a }
    let mut ids = [a, b]
    swap(link.at, ids[1])
    assert link.at == b and ids[1] == a
    let mut some: arena.Id<Node>? = a
    clear(some)
    assert some == none
}
```

```text
avocet test --offline testset/defects/mut_handle_argument.avo
```

```text
error[E3099]: Assertion failed in test "handles passed by mut": assert p == b and q == a.
```

케이스의 테스트 본문을 `main`으로 옮겨 실행한 결과다.

| 명령 | 결과 |
| --- | --- |
| `avocet test` (JIT) | 단언 실패 |
| `avocet run` (Debug) | 단언 실패 |
| `avocet run --release` | 통과 |
| `avocet build --target=wasm32-wasip2` | 통과 |

## 영향과 원인

- 영향받는 타깃: Cranelift를 쓰는 JIT와 Debug. LLVM Release와 WASM은 정상이다.
- 원인: [`places.rs`](../../../crates/avocet-codegen-cranelift/src/cfg/places.rs)의 `spill_mut_args`가 `mut` 인자를 담을 스택 칸을 언제나 8바이트로 잡는다. `Id<T>`는 16바이트이므로 뒤쪽 8바이트가 옆 칸을 덮어쓴다.
- 명세 근거: §3 규칙 2. `mut`는 호출한 쪽의 변수를 바꾼다.

## 범위

### 포함

- 스택 칸의 크기 수정과 회귀 케이스. 필드와 리스트 원소로 넘기는 경우도 같은 경로를 쓴다.

### 제외

- 다른 백엔드의 변경.

## 관련 계약과 설계

- 명세: [압축 명세](../../spec/avocet-spec.md)

## 수정 계획

1. [x] 스택 칸을 값의 크기에 맞춰 잡는다.
2. [x] 변수, 필드, 원소, 옵션을 다루는 회귀 케이스를 추가한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 재현 사례 | `language_defect_cases_e2e`의 `mut_handle_argument` | JIT, Debug, LLVM Release, WASM에서 기대 결과와 일치 | 통과 |
| 관련 회귀 | `avocet-codegen-cranelift`와 `avocet-cli`에서 이름에 `mut`, `pool`, `arena`, `handle`이 있는 테스트 | 모두 통과 | 통과 |

## 결과

함수 값의 `mut` 매개변수(13f)를 시험하다가 발견했다. 일반 함수 호출에서도 재현되는 기존 결함이어서 따로 고쳤다.

`spill_mut_args`는 이제 변수의 Cranelift 타입으로 칸의 크기를 정한다. 같은 크기를 쓰는 다른 칸은 포인터 하나만 담으므로 바꾸지 않았다.
