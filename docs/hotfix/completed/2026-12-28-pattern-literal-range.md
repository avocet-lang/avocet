# Hotfix: 패턴의 정수 리터럴 범위를 검사하지 않음

상태: `completed` | 담당: `Claude` | 작성일: `2026-12-28` | 완료일: `2026-12-29`

심각도: `S3` | 진단 항목: `TYP-3` | 대상: Avocet 0.1.7, Windows x86-64

## 문제

### 현재 동작

`u8` 값의 `match`에 `300`이나 `-1`을 써도 통과한다. 이 분기는 절대 선택되지 않는다.

### 기대 동작

식의 리터럴과 같이 `E4001`로 거부한다.

### 재현

케이스: [`testset/defects/pattern_literal_range.avo`](../../../testset/defects/pattern_literal_range.avo)

```avocet
fn classify(status: u8) -> str {
    return match status {
        200 => "ok"
        300 => "redirect"
        _ => "other"
    }
}

test "an unreachable literal is rejected" {
    assert classify(200) == "ok"
}
```

```text
avocet test --offline testset/defects/pattern_literal_range.avo
```

```text
test "an unreachable literal is rejected" ... ok
```

거부해야 할 프로그램이 통과한다.

케이스의 테스트 본문을 `main`으로 옮겨 네이티브로 실행한 결과다.

| 명령 | 결과 |
| --- | --- |
| `avocet check` | 통과 |
| `avocet run` (Debug) | 정상 종료(트랩 없음) |
| `avocet run --release` | 정상 종료(트랩 없음) |

## 영향과 원인

- 영향받는 타깃: 타입 검사를 거치는 모든 타깃. WASM은 확인하지 않았다.
- 원인 판단(가설): `crates/avocet-hir/src/lower.rs`의 `PatternKind::IntLit` 처리가 숫자 타입인지는 확인하지만 값의 범위는 확인하지 않는 것으로 보인다.
- 근거: 위 재현 결과. 소스에서 원인을 끝까지 추적하지는 않았다. 소스 경로는 Avocet 컴파일러 저장소 기준이다.
- 확인한 원인: 패턴의 `IntLit` 분기가 `is_integer`만 확인하고 리터럴의 값은 보지 않는다.
- 명세 근거: §2 Primitives: “An integer literal must fit its type (`E4001`)”.

## 범위

### 포함

- 위 증상의 수정과 회귀 케이스 통과.

### 제외

- 이 문서에 적지 않은 새 문법이나 의미론의 추가.

## 관련 계약과 설계

- 명세: [압축 명세](../../spec/avocet-spec.md)
- 기존 회귀 케이스: [`testset/defects/pattern_literal_range.avo`](../../../testset/defects/pattern_literal_range.avo)

## 수정 계획

1. [x] 가설로 적은 원인을 디버거나 중간 표현 출력으로 확인하고 다른 백엔드의 영향을 조사한다.
2. [x] 패턴 리터럴에도 식 리터럴의 범위 검사를 적용한다. 음수 리터럴과 튜플·enum 안의 패턴을 포함한다.
3. [x] JIT, Debug, LLVM Release, WASM의 결과가 같은지 확인한다.
4. [x] 관련 문서와 이 계획의 결과를 갱신한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 재현 사례 | `language_defect_cases_e2e`의 `pattern_literal_range` | JIT, Debug, LLVM Release, WASM에서 기대 결과와 일치 | 통과 |
| 관련 회귀 | `avocet-hir`의 `defect_rules_tests` | 모두 통과 | 통과 |

## 결과

정수 패턴은 대상이 숫자인지만 확인했다. 식 리터럴의 범위 검사를 `check_int_literal_range`로 분리해 패턴도 함께 쓴다. [`defect_rules_tests.rs`](../../../crates/avocet-hir/tests/defect_rules_tests.rs)가 음수, 튜플·옵션 안의 패턴, `i8`과 `u64`의 경계값을 확인한다. 패턴이 거부되므로 백엔드에는 영향이 없다.
