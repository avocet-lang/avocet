# Hotfix: `contains`와 `index_of`가 구조적 동등성을 지원하지 않음

상태: `completed` | 담당: `Claude` | 작성일: `2026-12-28` | 완료일: `2026-12-29`

심각도: `S4` | 진단 항목: `COL-3` | 대상: Avocet 0.1.7, Windows x86-64

## 문제

### 현재 동작

원소가 레코드, 튜플, 옵션, 리스트면 `E4014`다. 같은 비교를 `any(|x| x == v)`로 쓰면 통과한다.

### 기대 동작

`==`를 쓸 수 있는 모든 원소 타입에서 동작한다.

### 재현

케이스: [`testset/defects/contains_structural_equality.avo`](../../../testset/defects/contains_structural_equality.avo)

```avocet
struct Point {
    x: i64
    y: i64
}

test "contains compares records by value" {
    let path = [Point { x: 0, y: 0 }, Point { x: 1, y: 2 }]
    assert path.contains(Point { x: 1, y: 2 })
    assert not path.contains(Point { x: 2, y: 1 })
}

test "index_of compares tuples and optionals by value" {
    let pairs = [(1, "a"), (2, "b")]
    let slots: [i64?] = [Some(4), none]
    assert pairs.index_of((2, "b")) == Some(1)
    assert slots.index_of(none) == Some(1)
}
```

```text
avocet test --offline testset/defects/contains_structural_equality.avo
```

```text
test "contains compares records by value" ... FAILED
test "index_of compares tuples and optionals by value" ... FAILED
error[E4014]: Method 'contains' requires comparable ('==') elements, found 'Point'.
  --> contains_structural_equality.avo:9:21
   | assert not path.contains(Point { x: 2, y: 1 })
   = 'Point' elements are not comparable ('==')
error[E4014]: Method 'index_of' requires comparable ('==') elements, found 'i64?'.
  --> contains_structural_equality.avo:16:18
   | assert slots.index_of(none) == Some(1)
   = 'i64?' elements are not comparable ('==')
```

케이스의 테스트 본문을 `main`으로 옮겨 네이티브로 실행한 결과다.

| 명령 | 결과 |
| --- | --- |
| `avocet check` | E4014 |
| `avocet run` (Debug) | E4014 |

### 우회 방법

다음 코드는 같은 컴파일러에서 통과한다.

```avocet
test "workaround" {
    let pairs = [(1, "a"), (2, "b")]
    assert pairs.any(|p| p == (2, "b"))
}
```

## 영향과 원인

- 영향받는 타깃: 위 표에서 확인한 네이티브 경로. LLVM Release는 확인하지 않았다. WASM은 확인하지 않았다.
- 원인 판단(확인): `crates/avocet-hir/src/lower/core_methods.rs`는 `is_equatable`로 원소를 검사하고, 이 함수는 숫자, `bool`, `str`, `Id`만 받는다. RFC-0019의 구조적 비교가 반영되지 않았다.
- 근거: 위 재현 결과와 컴파일러 소스. 소스 경로는 Avocet 컴파일러 저장소 기준이다.
- 명세 근거: §4: 구조적 동등성은 레코드, 튜플, enum, 옵션, `Result`, 리스트, 맵에 적용된다. §2 Core Library의 `contains`와 `index_of`에는 원소 타입의 제한이 없다.

## 범위

### 포함

- 위 증상의 수정과 회귀 케이스 통과.

### 제외

- 이 문서에 적지 않은 새 문법이나 의미론의 추가.

## 관련 계약과 설계

- 명세: [압축 명세](../../spec/avocet-spec.md)
- 기존 회귀 케이스: [`testset/defects/contains_structural_equality.avo`](../../../testset/defects/contains_structural_equality.avo)

## 수정 계획

1. [x] 원인이 소스와 일치하는지 다시 확인하고 다른 백엔드의 영향을 조사한다.
2. [x] `==`의 비교 계획을 쓰는 판정으로 바꾸고 원소 비교도 `==`와 같은 하강을 쓴다. 함수 값처럼 비교할 수 없는 타입은 계속 거부한다.
3. [x] JIT, Debug, LLVM Release, WASM의 결과가 같은지 확인한다.
4. [x] 관련 문서와 이 계획의 결과를 갱신한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 재현 사례 | `language_defect_cases_e2e`의 `contains_structural_equality` | JIT, Debug, LLVM Release, WASM에서 기대 결과와 일치 | 통과 |
| 관련 회귀 | `avocet-hir`의 `defect_rules_tests`, `language_defect_cases_e2e`의 `edges::list_search` | 모두 통과 | 통과 |

## 결과

원소 타입을 `is_equatable`로 제한하던 검사를 없애고 `==`와 같은 비교 계획(`plan_equality`)을 만든다. 원소를 비교하는 식은 이 계획을 쓰므로 부동소수점의 NaN과 `-0.0`도 `==`와 같다. 제네릭 함수에서는 타입 인자가 정해진 뒤 검사한다. [`list_search.avo`](../../../crates/avocet-cli/tests/defect_edges/list_search.avo)가 네 백엔드에서, [`defect_rules_tests.rs`](../../../crates/avocet-hir/tests/defect_rules_tests.rs)가 비교할 수 없는 원소를 확인한다.
