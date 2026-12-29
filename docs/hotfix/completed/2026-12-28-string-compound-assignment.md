# Hotfix: 문자열과 `Duration`에 `+=`를 쓸 수 없음

상태: `completed` | 담당: `Claude` | 작성일: `2026-12-28` | 완료일: `2026-12-29`

심각도: `S4` | 진단 항목: `IMP-6` | 대상: Avocet 0.1.7, Windows x86-64

## 문제

### 현재 동작

`text += "b"`와 `total += std.time.sec(1)`을 `E4001`(숫자 대상이 필요함)로 거부한다. `text = text + "b"`는 통과한다.

### 기대 동작

`target = target + value`와 같은 결과를 낸다.

### 재현

케이스: [`testset/defects/string_compound_assignment.avo`](../../../testset/defects/string_compound_assignment.avo)

```avocet
test "a string supports +=" {
    let mut text = "a"
    text += "b"
    assert text == "ab"
}

test "a duration supports +=" {
    let mut total = std.time.sec(1)
    total += std.time.sec(1)
    assert total == std.time.sec(2)
}
```

```text
avocet test --offline testset/defects/string_compound_assignment.avo
```

```text
test "a string supports +=" ... FAILED
test "a duration supports +=" ... FAILED
error[E4001]: Compound assignment requires an numeric target, found 'str'.
  --> string_compound_assignment.avo:3:5
   | text += "b"
   = expected numeric type
error[E4001]: Compound assignment requires an numeric target, found 'std.time.Duration'.
  --> string_compound_assignment.avo:9:5
   | total += std.time.sec(1)
   = expected numeric type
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
test "workaround" {
    let mut text = "a"
    text = text + "b"
    assert text == "ab"
}
```

## 영향과 원인

- 영향받는 타깃: 위 표에서 확인한 네이티브 경로. LLVM Release는 확인하지 않았다. WASM은 확인하지 않았다.
- 원인 판단(확인): `crates/avocet-hir/src/lower.rs`의 복합 대입 검사가 대상 타입에 `is_numeric`을 요구한다. 이항 `+`가 받는 `str`과 `Duration`은 빠져 있다.
- 근거: 위 재현 결과와 컴파일러 소스. 소스 경로는 Avocet 컴파일러 저장소의 커밋 `569390a` 기준이다.
- 명세 근거: §5: “A compound assignment such as `target += value` … applies the operator, and stores the result”. `+`는 `str`(§2)과 `Duration`(§2 `std.time`)에도 정의된다.

## 범위

### 포함

- 위 증상의 수정과 회귀 케이스 통과.

### 제외

- 이 문서에 적지 않은 새 문법이나 의미론의 추가.

## 관련 계약과 설계

- 명세: [압축 명세](../../spec/avocet-spec.md)
- 기존 회귀 케이스: [`testset/defects/string_compound_assignment.avo`](../../../testset/defects/string_compound_assignment.avo)

## 수정 계획

1. [x] 원인이 소스와 일치하는지 다시 확인하고 다른 백엔드의 영향을 조사한다.
2. [x] `+=`와 `-=`가 이항 연산자의 타입 규칙을 함께 쓰게 한다. 대상의 위치는 한 번만 평가한다.
3. [x] JIT, Debug, LLVM Release, WASM의 결과가 같은지 확인한다.
4. [x] 관련 문서와 이 계획의 결과를 갱신한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 재현 사례 | `language_defect_cases_e2e`의 `string_compound_assignment` | JIT, Debug, LLVM Release, WASM에서 기대 결과와 일치 | 통과 |
| 관련 회귀 | `avocet-hir`의 `defect_rules_tests`, `language_defect_cases_e2e`의 `edges::compound_assignment_places` | 모두 통과 | 통과 |

## 결과

복합 대입은 숫자 대상만 받았다. 이제 `str`의 `+=`와 `Duration`의 `+=`·`-=`를 이항 연산과 같은 규칙으로 받는다. MIR은 대상의 위치를 한 번 평가하고, 현재 값을 읽어 새 값을 계산한 뒤 대입한다.

[`compound_assignment_places.avo`](../../../crates/avocet-cli/tests/defect_edges/compound_assignment_places.avo)가 필드·원소·맵 항목, 위치의 단일 평가, 이전 문자열을 함께 가진 변수를 네 백엔드와 엄격 할당 감사로 확인한다. 정의되지 않은 연산은 [`defect_rules_tests.rs`](../../../crates/avocet-hir/tests/defect_rules_tests.rs)가 확인한다.
