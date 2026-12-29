# Hotfix: 커널이 호출하는 함수에 반복문과 가변 변수를 쓸 수 없음

상태: `completed` | 담당: `Claude` | 작성일: `2026-12-28` | 완료일: `2026-12-30`

심각도: `S4` | 진단 항목: `IMP-10` | 대상: Avocet 0.1.7, Windows x86-64

## 문제

### 현재 동작

0.1.7은 커널 안의 사용자 함수 호출을 모두 컴파일하지 못한다. `check`는 통과하고 `test`가 위치 없는 내부 오류로 끝난다.

### 기대 동작

힙을 쓰지 않는 함수라면 반복문과 가변 변수가 있어도 커널에서 호출한다.

### 재현

케이스: [`testset/defects/kernel_function_body.avo`](../../../testset/defects/kernel_function_body.avo)

```avocet
fn triangle(n: i64) -> i64 {
    let mut sum = 0
    let mut left = n
    while left > 0 {
        sum += left
        left -= 1
    }
    return sum
}

fn triangles(values: [i64]) -> [i64] {
    return std.par.map(values, |x| triangle(x))
}

test "a kernel calls a function with a loop" {
    assert triangles([1, 2, 3]) == [1, 3, 6]
}
```

```text
avocet test --offline testset/defects/kernel_function_body.avo
```

```text
error: Cranelift JIT failed: unsupported expression in std.par kernel: Call { callee: Function(FnId(0)), args: [MirCallArg { expr: MirExpr { kind: Local(LocalId(1)), ty: I64, span: ByteSpan { start: 2
```

`run`은 케이스의 테스트 본문을 `main`으로 옮겨 실행한 결과다.

| 명령 | 결과 |
| --- | --- |
| `avocet check` | 통과 |
| `avocet test` (JIT) | 위치와 코드 없는 내부 오류 |
| `avocet run` (Debug) | 위치와 코드 없는 내부 오류 |
| `avocet test`, 소스 `569390a` 빌드 | `E4017` |

### 우회 방법

다음 코드는 같은 컴파일러에서 통과한다.

```avocet
fn triangles(values: [i64]) -> [i64] {
    return std.par.map(values, |x| x * (x + 1) / 2)
}

test "workaround" {
    assert triangles([1, 2, 3]) == [1, 3, 6]
}
```

## 영향과 원인

- 영향받는 타깃: 위 표에서 확인한 네이티브 경로. LLVM Release는 확인하지 않았다. WASM은 확인하지 않았다.
- 원인 판단(확인): 0.1.7의 커널 생성에는 사용자 함수 호출의 처리가 없다. 이후 커밋 `95d2822`가 함수 본문을 펼치도록 고쳤지만, `crates/avocet-mir/src/par_kernel.rs`는 `while`, `for`, 가변 변수 대입, `match`, 계약이 있는 함수를 여전히 지원하지 않는 항목으로 거부한다.
- 근거: 위 재현 결과와 컴파일러 소스. 소스 경로는 Avocet 컴파일러 저장소의 커밋 `569390a` 기준이다.
- 명세 근거: §6.2: “Allowed: numeric list elements, captured scalars, scalar arithmetic, and calls to functions that follow the same rules”.

## 범위

### 포함

- 위 증상의 수정과 회귀 케이스 통과.

### 제외

- 이 문서에 적지 않은 새 문법이나 의미론의 추가.

## 관련 계약과 설계

- 명세: [압축 명세](../../spec/avocet-spec.md)
- 기존 회귀 케이스: [`testset/defects/kernel_function_body.avo`](../../../testset/defects/kernel_function_body.avo)

## 수정 계획

1. [x] 원인이 소스와 일치하는지 다시 확인하고 다른 백엔드의 영향을 조사한다.
2. [x] 함수를 펼치는 대신 커널에서 부를 수 있는 함수로 컴파일하거나, 펼치기가 제어 흐름을 다루게 한다. 제한을 유지하려면 §6.2에 적는다.
3. [x] JIT, Debug, LLVM Release, WASM의 결과가 같은지 확인한다.
4. [x] 관련 문서와 이 계획의 결과를 갱신한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 재현 사례 | `language_defect_cases_e2e`의 `kernel_function_body` | JIT, Debug, LLVM Release에서 기대 결과와 일치 | 통과 |
| 관련 회귀 | `language_defect_cases_e2e`의 `edges::kernel_loops`(네이티브), `cli_check_build_parity_e2e`의 `std_par_check_diagnoses_unsupported_kernels_with_locations` | 모두 통과 | 통과 |
| 관련 회귀 | `avocet-mir`의 전체 테스트, `avocet-codegen-mlir`의 GPU·`par`·계약 테스트, `avocet-cli`에서 `compute`, `gpu`, `kernel`, `wasm_build`가 있는 테스트 | 모두 통과 | 통과 |

## 결과

문서에 적은 원인이 맞았다. 커널은 부르는 함수를 스칼라 식 하나로 펼쳤고, 식으로 나타낼 수 없는 반복문과 대입은 거부했다.

두 계획 중에서 펼치기에 제어 흐름을 더하는 대신 `std.par` 호출을 MIR에서 일반 반복문으로 바꾸는 쪽을 택했다. 커널 생성기마다 반복문, 트랩, 계약을 따로 구현하지 않아도 되고 JIT, Debug, Release의 결과가 일반 코드와 같다. 네이티브 백엔드의 `std.par`는 원래 한 스레드의 반복문이므로 의미가 달라지지 않는다. 대신 이런 커널에는 SIMD와 GPU 코드를 만들지 않으며, 명세 §6.2에 이 점을 적었다. 식으로 펼칠 수 있는 커널은 전과 같은 코드를 만든다.

확인하면서 두 가지를 더 고쳤다. 다른 모듈의 함수는 반복문이 있으면 힙 사용을 검사하기 전에 거부했으므로, 이제 부르는 함수까지 힙 사용을 먼저 검사한다. 계약의 조건도 검사한다. 값을 반환하지 않는 함수를 커널 안에서 부르면 "heap type '()'"이라는 `E5010`이 나왔는데, 지역 변수를 `mut` 인자로 넘기는 정상 코드이므로 허용한다.

WASM은 인라인 커널을 지원하지 않지만, 반복문으로 바뀐 커널은 컴파일되고 같은 결과를 낸다. 커널 클로저 안의 `return`은 여전히 `E4017`이다.
