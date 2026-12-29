# Hotfix: `impl<T: Trait>`의 제한을 메서드 본문에서 쓸 수 없음

상태: `completed` | 담당: `Claude` | 작성일: `2026-12-28` | 완료일: `2026-12-29`

심각도: `S4` | 진단 항목: `IMP-2` | 대상: Avocet 0.1.7, Windows x86-64

## 문제

### 현재 동작

`impl<T: Score> Ranked<T>`의 메서드에서 `self.item.score()`를 호출하면 `E4008`로 거부한다. 제한을 메서드의 타입 매개변수에 적으면 통과한다.

### 기대 동작

`impl`에 적은 제한을 그 안의 모든 메서드에서 사용한다.

### 재현

케이스: [`testset/defects/impl_type_parameter_bound.avo`](../../../testset/defects/impl_type_parameter_bound.avo)

```avocet
trait Score {
    fn score(self) -> i64
}

struct Player {
    points: i64
}

impl Score for Player {
    fn score(self) -> i64 {
        return self.points
    }
}

struct Ranked<T> {
    item: T
}

impl<T: Score> Ranked<T> {
    fn rank(self) -> i64 {
        return self.item.score() + 1
    }
}

test "an impl bound is available in its methods" {
    let ranked = Ranked { item: Player { points: 4 } }
    assert ranked.rank() == 5
}
```

```text
avocet test --offline testset/defects/impl_type_parameter_bound.avo
```

```text
error[E4008]: Unknown method 'score' on type 'T'.
  --> impl_type_parameter_bound.avo:21:26
   | return self.item.score() + 1
   = type 'T' has no method 'score'
```

`run`은 케이스의 테스트 본문을 `main`으로 옮겨 실행한 결과다.

| 명령 | 결과 |
| --- | --- |
| `avocet check` | `E4008` |
| `avocet test` (JIT) | `E4008` |
| `avocet run` (Debug) | `E4008` |
| `avocet test`, 소스 `569390a` 빌드 | `E4008` |

### 우회 방법

다음 코드는 같은 컴파일러에서 통과한다.

```avocet
trait Score {
    fn score(self) -> i64
}

struct Player {
    points: i64
}

impl Score for Player {
    fn score(self) -> i64 {
        return self.points
    }
}

struct Ranked<T> {
    item: T
}

fn rank<T: Score>(ranked: Ranked<T>) -> i64 {
    return ranked.item.score() + 1
}

test "workaround" {
    assert rank(Ranked { item: Player { points: 4 } }) == 5
}
```

## 영향과 원인

- 영향받는 타깃: 위 표에서 확인한 네이티브 경로. LLVM Release는 확인하지 않았다. WASM은 확인하지 않았다.
- 원인 판단(확인): `crates/avocet-hir/src/lower.rs`가 메서드 본문을 검사할 때 `active_generic_bounds`에 메서드 시그니처의 제한만 넣고 `impl`의 제한은 넣지 않는다.
- 근거: 위 재현 결과와 컴파일러 소스. 소스 경로는 Avocet 컴파일러 저장소의 커밋 `569390a` 기준이다.
- 명세 근거: §2: “methods of generic impls are compiled once for each set of type arguments”. 문법의 `ImplDecl`은 제한이 있는 `GenericParams`를 받는다.

## 범위

### 포함

- 위 증상의 수정과 회귀 케이스 통과.

### 제외

- 이 문서에 적지 않은 새 문법이나 의미론의 추가.

## 관련 계약과 설계

- 명세: [압축 명세](../../spec/avocet-spec.md)
- 기존 회귀 케이스: [`testset/defects/impl_type_parameter_bound.avo`](../../../testset/defects/impl_type_parameter_bound.avo)

## 수정 계획

1. [x] 원인이 소스와 일치하는지 다시 확인하고 다른 백엔드의 영향을 조사한다.
2. [x] `impl`의 제한을 메서드의 제한과 합쳐 본문을 검사하고, 메서드를 호출할 때 `impl`의 제한도 확인한다.
3. [x] JIT, Debug, LLVM Release, WASM의 결과가 같은지 확인한다.
4. [x] 관련 문서와 이 계획의 결과를 갱신한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 재현 사례 | `language_defect_cases_e2e`의 `impl_type_parameter_bound` | JIT, Debug, LLVM Release, WASM에서 기대 결과와 일치 | 통과 |
| 관련 회귀 | `avocet-hir`의 `defect_rules_tests`, `language_defect_cases_e2e`의 `edges::impl_bounds` | 모두 통과 | 통과 |

## 결과

`impl`의 제약을 메서드 시그니처의 제약에 넣는다. 본문 검사, 호출 검사, 다른 모듈에 내보내는 시그니처가 모두 이 목록을 쓰므로 한 곳만 바꾸면 된다. 지금까지 받아들이던 호출 가운데 `impl`의 제약을 만족하지 않는 것은 `E4014`가 된다.

[`impl_bounds.avo`](../../../crates/avocet-cli/tests/defect_edges/impl_bounds.avo)가 제약이 여럿인 `impl`과 자기 타입 매개변수가 있는 메서드를 네 백엔드에서, [`defect_rules_tests.rs`](../../../crates/avocet-hir/tests/defect_rules_tests.rs)가 제약을 만족하지 않는 호출을 확인한다.
