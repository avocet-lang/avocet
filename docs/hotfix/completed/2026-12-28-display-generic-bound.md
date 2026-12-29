# Hotfix: `T: Display` 값을 보간하거나 출력할 수 없음

상태: `completed` | 담당: `Claude` | 작성일: `2026-12-28` | 완료일: `2026-12-29`

심각도: `S4` | 진단 항목: `IMP-2` | 대상: Avocet 0.1.7, Windows x86-64

## 문제

### 현재 동작

`fn describe<T: Display>(value: T)` 안의 `"{value}"`를 `E4001`로 거부한다. 같은 자리에서 `value.show()`는 호출할 수 있다.

### 기대 동작

`Display` 제한이 있는 값을 `show`로 바꿔 출력한다.

### 재현

케이스: [`testset/defects/display_generic_bound.avo`](../../../testset/defects/display_generic_bound.avo)

```avocet
trait Display {
    fn show(self) -> str
}

struct Tag {
    name: str
}

impl Display for Tag {
    fn show(self) -> str {
        return "#{self.name}"
    }
}

fn describe<T: Display>(value: T) -> str {
    return "[{value}]"
}

test "a Display bound allows interpolation" {
    assert describe(Tag { name: "new" }) == "[#new]"
}
```

```text
avocet test --offline testset/defects/display_generic_bound.avo
```

```text
error[E4001]: Cannot print value of type 'T' in string interpolation; expected str, a number, bool, or a type that implements 'Display'.
  --> display_generic_bound.avo:16:15
   | return "[{value}]"
   = implement 'Display' with 'fn show(self) -> str'
```

`run`은 케이스의 테스트 본문을 `main`으로 옮겨 실행한 결과다.

| 명령 | 결과 |
| --- | --- |
| `avocet check` | `E4001` |
| `avocet test` (JIT) | `E4001` |
| `avocet run` (Debug) | `E4001` |
| `avocet test`, 소스 `569390a` 빌드 | `E4001` |

### 우회 방법

다음 코드는 같은 컴파일러에서 통과한다.

```avocet
trait Display {
    fn show(self) -> str
}

struct Tag {
    name: str
}

impl Display for Tag {
    fn show(self) -> str {
        return "#{self.name}"
    }
}

fn describe<T: Display>(value: T) -> str {
    return "[{value.show()}]"
}

test "workaround" {
    assert describe(Tag { name: "new" }) == "[#new]"
}
```

## 영향과 원인

- 영향받는 타깃: 위 표에서 확인한 네이티브 경로. LLVM Release는 확인하지 않았다. WASM은 확인하지 않았다.
- 원인 판단(확인): `crates/avocet-hir/src/lower.rs`의 `display_show_call`이 구체 타입의 `trait_impls`만 찾는다. 타입 매개변수에 걸린 `active_generic_bounds`는 보지 않는다.
- 근거: 위 재현 결과와 컴파일러 소스. 소스 경로는 Avocet 컴파일러 저장소의 커밋 `569390a` 기준이다.
- 명세 근거: §2 Strings and Standard Output: “Named user-defined values can be printed or interpolated only when their type implements `Display`”. `T: Display`는 이 조건을 보장한다.

## 범위

### 포함

- 위 증상의 수정과 회귀 케이스 통과.

### 제외

- 이 문서에 적지 않은 새 문법이나 의미론의 추가.

## 관련 계약과 설계

- 명세: [압축 명세](../../spec/avocet-spec.md)
- 기존 회귀 케이스: [`testset/defects/display_generic_bound.avo`](../../../testset/defects/display_generic_bound.avo)

## 수정 계획

1. [x] 원인이 소스와 일치하는지 다시 확인하고 다른 백엔드의 영향을 조사한다.
2. [x] 타입 매개변수이면 제한에 `Display`가 있는지 확인하고, 트레이트 메서드 호출로 낮춘다.
3. [x] JIT, Debug, LLVM Release, WASM의 결과가 같은지 확인한다.
4. [x] 관련 문서와 이 계획의 결과를 갱신한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 재현 사례 | `language_defect_cases_e2e`의 `display_generic_bound` | JIT, Debug, LLVM Release, WASM에서 기대 결과와 일치 | 통과 |
| 관련 회귀 | `avocet-hir`의 `defect_rules_tests`, `language_defect_cases_e2e`의 `edges::display_bounds` | 모두 통과 | 통과 |

## 결과

`display_show_call`이 구체 타입의 구현만 찾던 것이 원인이었다. 타입 매개변수이면 그 제약에 `Display`가 있는지 본다. 호출은 단형화가 구체 타입의 `show`로 바꾼다.

[`display_bounds.avo`](../../../crates/avocet-cli/tests/defect_edges/display_bounds.avo)가 `impl`의 제약과 함수의 제약을 네 백엔드에서, [`defect_rules_tests.rs`](../../../crates/avocet-hir/tests/defect_rules_tests.rs)가 다른 제약만 있는 경우의 `E4001`을 확인한다.
