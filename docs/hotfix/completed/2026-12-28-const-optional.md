# Hotfix: 옵션 타입 상수를 만들 수 없음

상태: `completed` | 담당: `Claude` | 작성일: `2026-12-28` | 완료일: `2026-12-29`

심각도: `S4` | 진단 항목: `IMP-6` | 대상: Avocet 0.1.7, Windows x86-64

## 문제

### 현재 동작

`const LIMIT: i64? = none`은 상수 검사를 통과한 뒤 `E4017`이 되고, `test`에서는 위치 없는 내부 오류로 끝난다. `const LIMIT: i64? = 5`는 `E4007`이 된다.

### 기대 동작

`none`과 `Some` 값을 상수로 받는다.

### 재현

케이스: [`testset/defects/const_optional.avo`](../../../testset/defects/const_optional.avo)

```avocet
const NO_LIMIT: i64? = none
const LIMIT: i64? = 5

test "a constant holds none" {
    assert (NO_LIMIT ?? 3) == 3
}

test "a constant wraps a plain value" {
    assert (LIMIT ?? 3) == 5
}
```

```text
avocet test --offline testset/defects/const_optional.avo
```

```text
error[E4007]: Initializer of 'const' must be a compile-time constant expression.
  --> const_optional.avo:2:21
   | const LIMIT: i64? = 5
   = not a compile-time constant expression
```

`run`은 케이스의 테스트 본문을 `main`으로 옮겨 실행한 결과다.

| 명령 | 결과 |
| --- | --- |
| `avocet check` | `E4007` |
| `avocet test` (JIT) | `E4007` |
| `avocet run` (Debug) | `E4007` |
| `avocet test`, 소스 `569390a` 빌드 | `E4007` |

### 우회 방법

다음 코드는 같은 컴파일러에서 통과한다.

```avocet
fn no_limit() -> i64? {
    return none
}

test "workaround" {
    assert (no_limit() ?? 3) == 3
}
```

## 영향과 원인

- 영향받는 타깃: 위 표에서 확인한 네이티브 경로. LLVM Release는 확인하지 않았다. WASM은 확인하지 않았다.
- 원인 판단(확인): `crates/avocet-hir/src/const_eval.rs`의 상수 평가에 `none`과 옵션 값의 처리가 없어 `unsupported const expression: NoneLit`을 낸다. `none`은 상수 식 검사에서 걸러지지도 않는다.
- 근거: 위 재현 결과와 컴파일러 소스. 소스 경로는 Avocet 컴파일러 저장소의 커밋 `569390a` 기준이다.
- 명세 근거: §2 Constant는 타입 표기를 요구할 뿐 타입을 제한하지 않는다. §2 Optional: “A `T` where a `T?` is expected (binding, …) becomes `Some(value)`”.

## 범위

### 포함

- 위 증상의 수정과 회귀 케이스 통과.

### 제외

- 이 문서에 적지 않은 새 문법이나 의미론의 추가.

## 관련 계약과 설계

- 명세: [압축 명세](../../spec/avocet-spec.md)
- 기존 회귀 케이스: [`testset/defects/const_optional.avo`](../../../testset/defects/const_optional.avo)

## 수정 계획

1. [x] 원인이 소스와 일치하는지 다시 확인하고 다른 백엔드의 영향을 조사한다.
2. [x] 상수 값에 옵션을 추가한다. 지원하지 않기로 하면 `none`도 `E4007`로 거부하고 명세에 상수의 타입을 적는다.
3. [x] JIT, Debug, LLVM Release, WASM의 결과가 같은지 확인한다.
4. [x] 관련 문서와 이 계획의 결과를 갱신한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 재현 사례 | `language_defect_cases_e2e`의 `const_optional` | JIT, Debug, LLVM Release, WASM에서 기대 결과와 일치 | 통과 |
| 관련 회귀 | `avocet-hir`의 `defect_rules_tests`, `language_defect_cases_e2e`의 `edges::const_optionals` | 모두 통과 | 통과 |

## 결과

상수 평가에 옵션 값을 추가했다. 백엔드는 상수를 워드 하나로 다루므로 옵션 상수는 쓰는 자리에서 값으로 펼친다. 대입의 대상은 상수로 남겨 `E2042`를 그대로 낸다.

`none` 상수를 `??`나 `match`로 검사하면 여전히 컴파일되지 않았다. 원인은 상수가 아니라 `none ?? 3` 자체였다. 검사 대상이 `none` 리터럴이면 MIR 피연산자에 타입이 없어 네이티브 선택이 거부했다. 이제 식의 타입을 가진 임시 값에서 읽는다. [`const_optionals.avo`](../../../crates/avocet-cli/tests/defect_edges/const_optionals.avo)가 네 백엔드에서 확인한다.
