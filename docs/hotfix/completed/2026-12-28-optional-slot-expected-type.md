# Hotfix: `T?` 자리의 값에 기대 타입 `T`가 전달되지 않음

상태: `completed` | 담당: `Claude` | 작성일: `2026-12-28` | 완료일: `2026-12-29`

심각도: `S4` | 진단 항목: `TYP-2` | 대상: Avocet 0.1.7, Windows x86-64

## 문제

### 현재 동작

`let retries: u8? = 5`가 `E4001`이다. `Result<i64, str>? = Ok(1)`과 `[i64]? = []`는 `E4017`이고, `(fn(i64) -> i64)? = |x| x + 1`은 `check` 뒤 코드 생성에서 `<error>` 타입으로 실패한다. `Some(5)`로 쓰면 통과한다.

### 기대 동작

안쪽 식을 `T`로 검사한 뒤 `Some`으로 감싼다.

### 재현

케이스: [`testset/defects/optional_slot_expected_type.avo`](../../../testset/defects/optional_slot_expected_type.avo)

```avocet
struct Limits {
    retries: u8?
}

test "a narrow literal fills an optional slot" {
    let limits = Limits { retries: 5 }
    let ratio: f32? = 1.5
    assert limits.retries == Some(5)
    assert ratio == Some(1.5)
}

test "a result fills an optional slot" {
    let outcome: Result<i64, str>? = Ok(1)
    assert outcome == Some(Ok(1))
}

test "a lambda fills an optional slot" {
    let step: (fn(i64) -> i64)? = |x| x + 1
    assert step != none
}
```

```text
avocet test --offline testset/defects/optional_slot_expected_type.avo
```

```text
error: Cranelift JIT failed: native code generation does not support a return value of type '<error>' (<error>: type is unresolved) in '$closure$4' yet
```

케이스의 테스트 본문을 `main`으로 옮겨 네이티브로 실행한 결과다.

| 명령 | 결과 |
| --- | --- |
| `avocet check` | E4001 |
| `avocet run` (Debug) | E4001; E4017 |

### 우회 방법

다음 코드는 같은 컴파일러에서 통과한다.

```avocet
test "workaround" {
    let a: u8? = Some(5)
    let b: Result<i64, str>? = Some(Ok(1))
    assert a == Some(5)
    assert b == Some(Ok(1))
}
```

## 영향과 원인

- 영향받는 타깃: 타입 검사를 거치는 모든 타깃. LLVM Release는 확인하지 않았다. WASM은 확인하지 않았다.
- 원인 판단(가설): `crates/avocet-hir/src/lower.rs`의 `coerce_optional`은 식의 타입을 정한 뒤에 감싼다. 그 전에 기대 타입 `T?`에서 `T`를 꺼내 안쪽 식에 전달하는 단계가 없는 것으로 보인다. 네 증상의 원인이 같은지는 수정하면서 확인한다.
- 근거: 위 재현 결과. 소스에서 원인을 끝까지 추적하지는 않았다. 소스 경로는 Avocet 컴파일러 저장소 기준이다.
- 명세 근거: §2 Optional: “A `T` where a `T?` is expected (binding, argument, field, return, branch) becomes `Some(value)`”.

## 범위

### 포함

- 위 증상의 수정과 회귀 케이스 통과.

### 제외

- 이 문서에 적지 않은 새 문법이나 의미론의 추가.

## 관련 계약과 설계

- 명세: [압축 명세](../../spec/avocet-spec.md)
- 기존 회귀 케이스: [`testset/defects/optional_slot_expected_type.avo`](../../../testset/defects/optional_slot_expected_type.avo)

## 수정 계획

1. [x] 가설로 적은 원인을 디버거나 중간 표현 출력으로 확인하고 다른 백엔드의 영향을 조사한다.
2. [x] 기대 타입이 `T?`이고 식이 `none`·`Some(...)`이 아니면 `T`를 기대 타입으로 검사하고 `Some`으로 감싼다.
3. [x] JIT, Debug, LLVM Release, WASM의 결과가 같은지 확인한다.
4. [x] 관련 문서와 이 계획의 결과를 갱신한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 재현 사례 | `language_defect_cases_e2e`의 `optional_slot_expected_type` | JIT, Debug, LLVM Release, WASM에서 기대 결과와 일치 | 통과 |
| 관련 회귀 | `avocet-hir`의 `defect_rules_tests`, `language_defect_cases_e2e`의 `edges::optional_slots` | 모두 통과 | 통과 |

## 결과

네 증상의 원인은 같았다. 기대 타입 `T?`를 그대로 안쪽 식에 넘겼고, 리터럴과 컬렉션, 람다는 `T?`에서 `T`를 찾지 않았다. `slot_payload`가 옵션이 아닌 값을 만드는 식의 기대 타입을 `T`로 바꾼다. 값의 범위도 payload 타입으로 검사하므로 `let n: u8? = 300`은 `E4001`이다. [`optional_slots.avo`](../../../crates/avocet-cli/tests/defect_edges/optional_slots.avo)가 네 백엔드에서 확인한다.
