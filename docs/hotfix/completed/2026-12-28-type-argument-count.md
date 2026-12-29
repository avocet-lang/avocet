# Hotfix: 타입 표기의 타입 인자 개수를 검사하지 않음

상태: `completed` | 담당: `Claude` | 작성일: `2026-12-28` | 완료일: `2026-12-29`

심각도: `S5` | 진단 항목: `IMP-3` | 대상: Avocet 0.1.7, Windows x86-64

## 문제

### 현재 동작

매개변수가 하나인 `Holder<A>`를 `Holder<i64, str>`이나 `Holder`로 쓰면, 개수가 틀렸다고 알리지 않고 네이티브 코드가 타입을 지원하지 않는다는 `E4017`을 낸다.

### 기대 동작

타입 표기에서 `E4003`으로 거부하고 필요한 개수를 알린다.

### 재현

케이스: [`testset/defects/type_argument_count.avo`](../../../testset/defects/type_argument_count.avo)

```avocet
struct Holder<A> {
    value: A
}

fn read(holder: Holder<i64, str>) -> i64 {
    return holder.value
}

test "a type takes as many arguments as it declares" {
    assert true
}
```

```text
avocet test --offline testset/defects/type_argument_count.avo
```

```text
error: Cranelift JIT failed: native code generation does not support a parameter of type 'Holder<i64, str>' (Holder<i64, str>: record type arguments are not concrete) in 'read' yet
```

`run`은 케이스의 테스트 본문을 `main`으로 옮겨 실행한 결과다.

| 명령 | 결과 |
| --- | --- |
| `avocet check` | `E4017` |
| `avocet test` (JIT) | 위치와 코드 없는 내부 오류 |
| `avocet run` (Debug) | `E4017` |
| `avocet test`, 소스 `569390a` 빌드 | 위치와 코드 없는 내부 오류 |

## 영향과 원인

- 영향받는 타깃: 위 표에서 확인한 네이티브 경로. LLVM Release는 확인하지 않았다. WASM은 확인하지 않았다.
- 원인 판단(가설): 타입 이름을 해석하는 단계에 선언의 매개변수 수와 비교하는 검사가 없는 것으로 보인다. 개수 검사는 `crates/avocet-hir/src/lower.rs`의 제네릭 함수 호출 경로에만 있다.
- 근거: 위 재현 결과. 소스에서 원인을 끝까지 추적하지는 않았다. 소스 경로는 Avocet 컴파일러 저장소의 커밋 `569390a` 기준이다.
- 확인한 원인: `resolve_type`이 인자를 그대로 `Ty::Named`에 담고 선언과 비교하지 않는다.
- 명세 근거: §2 Current backend limitations: `E4017`은 백엔드의 제한을 알리는 코드다. 제네릭 함수의 타입 인자 개수는 `E4003`으로 검사한다.

## 범위

### 포함

- 위 증상의 수정과 회귀 케이스 통과.

### 제외

- 이 문서에 적지 않은 새 문법이나 의미론의 추가.

## 관련 계약과 설계

- 명세: [압축 명세](../../spec/avocet-spec.md)
- 기존 회귀 케이스: [`testset/defects/type_argument_count.avo`](../../../testset/defects/type_argument_count.avo)

## 수정 계획

1. [x] 가설로 적은 원인을 디버거나 중간 표현 출력으로 확인하고 다른 백엔드의 영향을 조사한다.
2. [x] 타입 이름을 해석할 때 구조체, enum, 트레이트의 매개변수 수를 비교한다.
3. [x] JIT, Debug, LLVM Release, WASM의 결과가 같은지 확인한다.
4. [x] 관련 문서와 이 계획의 결과를 갱신한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 재현 사례 | `language_defect_cases_e2e`의 `type_argument_count` | JIT, Debug, LLVM Release, WASM에서 기대 결과와 일치 | 통과 |
| 관련 회귀 | `avocet-hir`의 `defect_rules_tests`, `language_generic_inference_e2e` | 모두 통과 | 통과 |

## 결과

타입 이름을 해석하는 단계에 개수 검사가 없어 잘못된 타입이 백엔드까지 갔다. `resolve_type`이 구조체, enum, 내장 타입(`Option`, `Result`, `Pool`, `Id`, `TaskHandle`), 기본 타입의 매개변수 수와 비교한다. [`defect_rules_tests.rs`](../../../crates/avocet-hir/tests/defect_rules_tests.rs)가 이 타입들과 이름이 같은 타입 매개변수를 확인한다.
