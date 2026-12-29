# Hotfix: 다형 재귀 함수에서 컴파일이 끝나지 않고 메모리를 소진함

상태: `completed` | 담당: `Claude` | 작성일: `2026-12-28` | 완료일: `2026-12-30`

심각도: `S1` | 진단 항목: `GEN-3` | 대상: Avocet 0.1.7, Windows x86-64

## 문제

### 현재 동작

`check`, `test`, `build`가 모두 끝나지 않는다. 작업 집합이 초당 약 600~700 MiB씩 늘어 5~6초에 3 GiB를 넘는 것을 확인하고 강제 종료했다.

### 기대 동작

특수화 한도를 넘었다는 진단을 재귀 호출 위치에 낸다.

### 재현

**주의: 메모리를 빠르게 소진한다. 시간과 메모리를 제한하고 실행한다.** 아래 코드를 `nest.avo`로 저장한다.

```avocet
fn nest<T>(value: T, depth: i64) -> i64 {
    if depth == 0 {
        return 0
    }
    return nest([value], depth - 1) + 1
}

pub fn main() {
    println(nest(1, 3))
}
```

```text
avocet check --offline nest.avo
```

```text
(출력 없음. 작업 집합이 3 GiB를 넘어 강제 종료)
```

## 영향과 원인

- 영향받는 타깃: 위 표에서 확인한 네이티브 경로. WASM은 확인하지 않았다.
- 원인 판단(확인): `crates/avocet-cli/src/main.rs`는 모듈 사이의 특수화 요청을 16회(`MAX_GENERIC_ROUNDS`)로 제한하지만, 한 모듈 안의 특수화에는 한도가 없다.
- 근거: 위 재현 결과와 컴파일러 소스. 소스 경로는 Avocet 컴파일러 저장소 기준이다.
- 명세 근거: §2: 제네릭 함수는 “compiled once for each set of type arguments a program uses”. 이 프로그램은 타입 인자의 집합이 무한하므로 거부해야 한다. 거부할 때의 오류 코드는 명세에 없다.

## 범위

### 포함

- 위 증상의 수정과 한도를 확인하는 회귀 테스트.

### 제외

- 이 문서에 적지 않은 새 문법이나 의미론의 추가.

## 관련 계약과 설계

- 명세: [압축 명세](../../spec/avocet-spec.md)
- 기존 회귀 케이스: 없음. 메모리를 소진하므로 회귀 케이스로 만들지 않았다.

## 수정 계획

1. [x] 원인이 소스와 일치하는지 다시 확인하고 다른 백엔드의 영향을 조사한다.
2. [x] 특수화할 때 타입의 깊이나 개수를 제한하고 진단을 낸다. 오류 코드를 명세에 추가한다.
3. [x] JIT, Debug, LLVM Release, WASM의 결과가 같은지 확인한다.
4. [x] 관련 문서와 이 계획의 결과를 갱신한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 재현 사례 | `language_defect_cases_e2e`의 `polymorphic_recursion` | JIT, Debug, LLVM Release, WASM에서 기대 결과와 일치 | 통과 |
| 관련 회귀 | `language_defect_cases_e2e`의 `edges::generic_recursion`, `packages_modules_and_imported_invariants_e2e`의 `endless_generic_instances_are_rejected_at_the_call`과 `generic_calls_pass_through_many_modules` | 모두 통과 | 통과 |
| 관련 회귀 | `avocet-mir`와 `avocet-mcp`의 전체 테스트, `avocet-cli`에서 이름에 `generic`, `mono`가 있거나 `packages_*`인 테스트 | 모두 통과 | 통과 |

## 결과

문서에 적은 원인이 맞았다. 한 모듈 안의 특수화에는 한도가 없었다. 인스턴스가 끝없이 생기려면 타입 인자가 끝없이 커져야 하므로 타입의 깊이와 크기를 제한한다. `(value, value)`처럼 한 번에 두 배가 되는 타입은 깊이 64에 이르기 전에 메모리를 소진하므로 타입의 수도 함께 제한한다. 한도를 넘는 첫 호출에서 멈추고 새 코드 `E4031`을 그 호출에 표시한다.

모듈 사이의 요청은 16회 반복으로 제한되어 있었고 진단에 위치와 코드가 없었다. 같은 타입 한도를 적용해 호출 위치에 `E4031`을 낸다. 이 16회 제한은 제네릭 호출이 17개 이상의 모듈을 차례로 거치는 정상 프로그램도 거부했다. 이제 거부하지 않으며, 반복 횟수의 상한 256회는 안전장치로만 남는다.

진단은 MIR에서 내므로 모든 타깃과 `check`, MCP, LSP에 똑같이 적용된다.
