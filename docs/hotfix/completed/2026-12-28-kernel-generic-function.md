# Hotfix: 커널에서 제네릭 함수를 호출하면 힙 타입으로 잘못 판단함

상태: `completed` | 담당: `Claude` | 작성일: `2026-12-28` | 완료일: `2026-12-30`

심각도: `S4` | 진단 항목: `IMP-10` | 대상: Avocet 0.1.7, Windows x86-64

## 문제

### 현재 동작

`larger<T>(a: T, b: T)`를 `i64`로 호출해도 `E5010`으로 거부한다. 진단은 매개변수가 힙 타입 `T`라고 알리지만 실제 타입은 `i64`다.

### 기대 동작

타입 인자를 적용한 시그니처로 판단해 호출을 허용한다.

### 재현

케이스: [`testset/defects/kernel_generic_function.avo`](../../../testset/defects/kernel_generic_function.avo)

```avocet
fn pick<T>(first: T, second: T, use_first: bool) -> T {
    return if use_first { first } else { second }
}

fn cap(values: [i64], limit: i64) -> [i64] {
    return std.par.map(values, |x| pick(x, limit, x < limit))
}

test "a kernel calls a generic function with scalars" {
    assert cap([1, 5, 9], 5) == [1, 5, 5]
}
```

```text
avocet test --offline testset/defects/kernel_generic_function.avo
```

```text
error[E5010]: Parallel kernel calls 'pick', which is not device-safe: parameter 'first' has heap type 'T'.
  --> kernel_generic_function.avo:6:36
   | return std.par.map(values, |x| pick(x, limit, x < limit))
   = 'pick' cannot run on the device
```

`run`은 케이스의 테스트 본문을 `main`으로 옮겨 실행한 결과다.

| 명령 | 결과 |
| --- | --- |
| `avocet check` | `E5010` |
| `avocet test` (JIT) | `E5010` |
| `avocet run` (Debug) | `E5010` |
| `avocet test`, 소스 `569390a` 빌드 | `E5010` |

### 우회 방법

다음 코드는 같은 컴파일러에서 통과한다.

```avocet
fn cap(values: [i64], limit: i64) -> [i64] {
    return std.par.map(values, |x| if x < limit { x } else { limit })
}

test "workaround" {
    assert cap([1, 5, 9], 5) == [1, 5, 5]
}
```

## 영향과 원인

- 영향받는 타깃: 위 표에서 확인한 네이티브 경로. LLVM Release는 확인하지 않았다. WASM은 확인하지 않았다.
- 원인 판단(확인): `crates/avocet-mir/src/kernel_safety.rs`의 `probe_fn`이 특수화하기 전의 시그니처를 검사한다. 타입 매개변수 `T`는 스칼라가 아니므로 힙 타입으로 분류된다.
- 근거: 위 재현 결과와 컴파일러 소스. 소스 경로는 Avocet 컴파일러 저장소의 커밋 `569390a` 기준이다.
- 명세 근거: §6.2: “calls to functions that follow the same rules”를 허용한다. §2: 제네릭 함수는 사용한 타입 인자마다 컴파일한다.

## 범위

### 포함

- 위 증상의 수정과 회귀 케이스 통과.

### 제외

- 이 문서에 적지 않은 새 문법이나 의미론의 추가.

## 관련 계약과 설계

- 명세: [압축 명세](../../spec/avocet-spec.md)
- 기존 회귀 케이스: [`testset/defects/kernel_generic_function.avo`](../../../testset/defects/kernel_generic_function.avo)

## 수정 계획

1. [x] 원인이 소스와 일치하는지 다시 확인하고 다른 백엔드의 영향을 조사한다.
2. [x] 호출의 타입 인자로 시그니처와 본문을 치환한 뒤 검사한다.
3. [x] JIT, Debug, LLVM Release, WASM의 결과가 같은지 확인한다.
4. [x] 관련 문서와 이 계획의 결과를 갱신한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 재현 사례 | `language_defect_cases_e2e`의 `kernel_generic_function` | JIT, Debug, LLVM Release에서 기대 결과와 일치 | 통과 |
| 관련 회귀 | `avocet-mir`의 `kernel_safety_tests`, `avocet-mcp`의 `mcp_sibling_modules_tests`, `language_defect_cases_e2e`의 `edges::kernel_generics`(네이티브) | 모두 통과 | 통과 |
| 관련 회귀 | `avocet-mir`, `avocet-mcp`의 전체 테스트, `avocet-codegen-mlir`의 GPU·`par` 테스트, `avocet-cli`에서 이름에 `par`, `kernel`, `generic`이 있는 테스트 | 모두 통과 | 통과 |

## 결과

문서에 적은 원인이 맞았다. 검사가 특수화보다 먼저 실행되어 타입 매개변수를 힙 타입으로 보았다. 검사를 특수화 뒤로 옮겨 인스턴스를 검사한다. 특수화되지 않은 제네릭 함수의 본문은 타입 매개변수를 스칼라로 보고 문자열 생성 같은 위반만 찾는다.

같은 원인으로 거부되던 두 형태도 고쳤다. `fn copy<T>(xs: [T])` 안의 커널은 인스턴스마다 검사하고 같은 커널의 오류는 한 번만 알린다. 다른 모듈의 제네릭 함수는 커널에 펼칠 본문을 내보내지 않아 `E4017`이었다. 이제 타입 매개변수를 남긴 본문을 내보내고 호출하는 쪽에서 타입을 채운다. MCP와 LSP의 검사도 같은 경로를 쓴다.

WASM은 `std.par` 커널 자체를 지원하지 않는다. 명세에 있는 제한이며 바꾸지 않았다.
