# Hotfix: `T?` 값을 `(T?)?` 자리에 넣으면 감싸지 않음

상태: `completed` | 담당: `Claude` | 작성일: `2026-12-28` | 완료일: `2026-12-29`

심각도: `S1` | 진단 항목: `TYP-2` | 대상: Avocet 0.1.7, Windows x86-64

## 문제

### 현재 동작

`check`는 통과한다. 값이 있으면 읽을 때 접근 위반이나 스택 넘침으로 죽고, `none`이면 `Some(none)` 대신 `none`이 된다.

### 기대 동작

`Some(inner)`로 감싸 깊이를 맞춘다.

### 재현

케이스: [`testset/defects/nested_optional_wrapping.avo`](../../../testset/defects/nested_optional_wrapping.avo)

```avocet
fn store(value: i64?) -> (i64?)? {
    let slot: (i64?)? = value
    return slot
}

test "a stored none keeps its depth" {
    let empty: i64? = none
    assert store(empty) != none
}

test "a present optional is wrapped once more" {
    let present: i64? = 4
    assert store(present) == Some(Some(4))
}
```

```text
avocet test --offline testset/defects/nested_optional_wrapping.avo
```

```text
종료 코드 0xC0000005
```

케이스의 테스트 본문을 `main`으로 옮겨 네이티브로 실행한 결과다.

| 명령 | 결과 |
| --- | --- |
| `avocet check` | 통과 |
| `avocet run` (Debug) | 단언 실패; STATUS_ACCESS_VIOLATION |
| `avocet run --release` | 단언 실패; STATUS_ACCESS_VIOLATION |

### 우회 방법

다음 코드는 같은 컴파일러에서 통과한다.

```avocet
test "workaround" {
    let v: i64? = 4
    let s: (i64?)? = Some(v)
    assert s == Some(Some(4))
}
```

## 영향과 원인

- 영향받는 타깃: 타입 검사를 거치는 모든 타깃. WASM은 확인하지 않았다.
- 원인 판단(확인): `crates/avocet-hir/src/lower.rs`의 `coerce_optional`은 `!matches!(expr.ty, Ty::Optional(_))`일 때만 감싼다. 식이 이미 옵션이면 깊이가 달라도 그대로 둔다.
- 근거: 위 재현 결과와 컴파일러 소스. 소스 경로는 Avocet 컴파일러 저장소 기준이다.
- 명세 근거: §2 Optional: `T`가 `T?` 자리에 오면 `Some(value)`가 된다. 여기서 `T`는 `i64?`다. §3은 저장된 `none`과 없는 값을 구분한다.

## 범위

### 포함

- 위 증상의 수정과 회귀 케이스 통과.

### 제외

- 이 문서에 적지 않은 새 문법이나 의미론의 추가.

## 관련 계약과 설계

- 명세: [압축 명세](../../spec/avocet-spec.md)
- 기존 회귀 케이스: [`testset/defects/nested_optional_wrapping.avo`](../../../testset/defects/nested_optional_wrapping.avo)

## 수정 계획

1. [x] 원인이 소스와 일치하는지 다시 확인하고 다른 백엔드의 영향을 조사한다.
2. [x] 옵션인지가 아니라 식의 타입이 기대 타입의 안쪽 타입과 같은지로 감쌀지를 정한다. 깊이가 정해지지 않은 `none` 리터럴은 가장 바깥의 `none`으로 유지한다.
3. [x] JIT, Debug, LLVM Release, WASM의 결과가 같은지 확인한다.
4. [x] 관련 문서와 이 계획의 결과를 갱신한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 재현 사례 | `language_defect_cases_e2e`의 `nested_optional_wrapping` | JIT, Debug, LLVM Release, WASM에서 기대 결과와 일치 | 통과 |
| 관련 회귀 | `avocet-hir`의 `defect_rules_tests`, `language_defect_cases_e2e`의 `edges::nested_optionals` | 모두 통과 | 통과 |

## 결과

`coerce_optional`은 식이 이미 옵션이면 깊이가 달라도 그대로 두었다. 이제 자리의 타입과 식의 타입을 끝까지 비교하는 `Ty::agrees_with`로 판단하고, 모자란 단계만큼 감싼다. 깊이를 스스로 정하지 않는 리터럴 `none`은 자리의 가장 바깥 `none`이 된다. `==`의 피연산자는 감싸지 않는다.

같은 원인이 있던 `??`와 `unwrap_or`의 기본값, 리스트 원소, `if`의 각 분기, 클로저의 결과도 고쳤다. 제네릭 매개변수 `T?`에 `T`를 넘기면 타입 인자를 정하지 못하던 문제도 함께 고쳤다. [`nested_optionals.avo`](../../../crates/avocet-cli/tests/defect_edges/nested_optionals.avo)가 네 백엔드에서 확인한다.
