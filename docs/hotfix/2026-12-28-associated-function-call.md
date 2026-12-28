# Hotfix: 사용자 타입의 연관 함수를 호출할 수 없음

상태: `draft` | 담당: `미정` | 작성일: `2026-12-28`

심각도: `S4` | 진단 항목: `GEN-6` | 대상: Avocet 0.1.7, Windows x86-64

## 문제

### 현재 동작

`self`가 없는 함수를 `impl`에 선언하면 통과하지만 `Point.origin()`으로 부르면 `E4002: Undefined symbol 'Point'`다. 선언한 함수를 부를 방법이 없다.

### 기대 동작

타입 이름으로 연관 함수를 호출한다. 지원하지 않는다면 선언을 거부해야 한다.

### 재현

케이스: [`testset/defects/associated_function_call.avo`](../../testset/defects/associated_function_call.avo)

```avocet
struct Point {
    x: i64
    y: i64
}

impl Point {
    fn origin() -> Point {
        return Point { x: 0, y: 0 }
    }
}

test "an associated function builds a value" {
    assert Point.origin() == Point { x: 0, y: 0 }
}
```

```text
avocet test --offline testset/defects/associated_function_call.avo
```

```text
test "an associated function builds a value" ... FAILED
error[E4002]: Undefined symbol 'Point'.
  --> associated_function_call.avo:13:12
   | assert Point.origin() == Point { x: 0, y: 0 }
   = 'Point' is not defined in this scope
```

케이스의 테스트 본문을 `main`으로 옮겨 네이티브로 실행한 결과다.

| 명령 | 결과 |
| --- | --- |
| `avocet check` | E4002 |
| `avocet run` (Debug) | E4002 |

### 우회 방법

다음 코드는 같은 컴파일러에서 통과한다.

```avocet
struct Point {
    x: i64
    y: i64
}

fn origin() -> Point {
    return Point { x: 0, y: 0 }
}

test "workaround" {
    assert origin().x == 0
}
```

## 영향과 원인

- 영향받는 타깃: 위 표에서 확인한 네이티브 경로. LLVM Release는 확인하지 않았다. WASM은 확인하지 않았다.
- 원인 판단(가설): `crates/avocet-hir/src/lower.rs`가 타입 이름을 수신자로 받는 경우를 enum 분기와 내장 `Pool.new`만 처리하는 것으로 보인다. RFC-0028은 다른 모듈 타입의 연관 함수를 호출할 수 없다고 적고 있어, 알려진 제한인지 확인이 필요하다.
- 근거: 위 재현 결과. 소스에서 원인을 끝까지 추적하지는 않았다. 소스 경로는 Avocet 컴파일러 저장소 기준이다.
- 명세 근거: §1 규칙 2: “Use `.` for modules, enum variants, and associated functions”.

## 범위

### 포함

- 위 증상의 수정과 회귀 케이스 통과.

### 제외

- 이 문서에 적지 않은 새 문법이나 의미론의 추가.

## 관련 계약과 설계

- 명세: [압축 명세](../spec/avocet-spec.md)
- 기존 회귀 케이스: [`testset/defects/associated_function_call.avo`](../../testset/defects/associated_function_call.avo)

## 수정 계획

1. [ ] 가설로 적은 원인을 디버거나 중간 표현 출력으로 확인하고 다른 백엔드의 영향을 조사한다.
2. [ ] 지원 여부를 먼저 정한다. 지원하면 `Type.name(args)`를 `impl`의 `self` 없는 함수로 해석하고 다른 모듈의 `mod.Type.name(args)`도 다룬다.
3. [ ] JIT, Debug, LLVM Release, WASM의 결과가 같은지 확인한다.
4. [ ] 관련 문서와 이 계획의 결과를 갱신한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 재현 사례 | `avocet run --offline -- testset/defects` | 컴파일 성공, “an associated function builds a value” 통과 | 미실행 |
| 관련 회귀 | `avocet run --offline`과 컴파일러 저장소의 테스트 | 기존 케이스 모두 통과 | 미실행 |

## 결과

구현 전이다.
