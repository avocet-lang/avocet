# Hotfix: 내장 타입에 구현한 트레이트의 메서드를 호출할 수 없음

상태: `completed` | 담당: `Claude` | 작성일: `2026-12-28` | 완료일: `2026-12-30`

심각도: `S4` | 진단 항목: `IMP-1` | 대상: Avocet 0.1.7, Windows x86-64

## 문제

### 현재 동작

`impl Doubled for i64`는 오류 없이 선언된다. 그러나 `n.doubled()`는 `E4008`, `T: Doubled` 제한에 넘기면 `E4014`가 된다. `str`과 `[i64]`도 같다.

### 기대 동작

구현한 메서드를 호출하고 제한도 만족한다. 지원하지 않는다면 `impl` 선언에서 거부해야 한다.

### 재현

케이스: [`testset/defects/builtin_type_trait_impl.avo`](../../../testset/defects/builtin_type_trait_impl.avo)

```avocet
trait Doubled {
    fn doubled(self) -> i64
}

impl Doubled for i64 {
    fn doubled(self) -> i64 {
        return self * 2
    }
}

fn twice<T: Doubled>(value: T) -> i64 {
    return value.doubled()
}

test "a trait method is callable on an integer" {
    let n = 4
    assert n.doubled() == 8
}

test "a built-in type satisfies a trait bound" {
    assert twice(5) == 10
}
```

```text
avocet test --offline testset/defects/builtin_type_trait_impl.avo
```

```text
error: Cranelift JIT failed: native code generation does not support the call '.doubled' in 'twice__i64' yet
```

`run`은 케이스의 테스트 본문을 `main`으로 옮겨 실행한 결과다.

| 명령 | 결과 |
| --- | --- |
| `avocet check` | `E4008` |
| `avocet test` (JIT) | 위치와 코드 없는 내부 오류 |
| `avocet run` (Debug) | `E4008`; `E4014` |
| `avocet test`, 소스 `569390a` 빌드 | 위치와 코드 없는 내부 오류 |

### 우회 방법

다음 코드는 같은 컴파일러에서 통과한다.

```avocet
trait Doubled {
    fn doubled(self) -> i64
}

struct Number {
    value: i64
}

impl Doubled for Number {
    fn doubled(self) -> i64 {
        return self.value * 2
    }
}

fn twice<T: Doubled>(value: T) -> i64 {
    return value.doubled()
}

test "workaround" {
    assert twice(Number { value: 5 }) == 10
}
```

## 영향과 원인

- 영향받는 타깃: 위 표에서 확인한 네이티브 경로. LLVM Release는 확인하지 않았다. WASM은 확인하지 않았다.
- 원인 판단(가설): 내장 타입의 메서드 조회(`crates/avocet-hir/src/lower/core_methods.rs`)가 정해진 이름만 찾고 사용자 구현을 보지 않는 것으로 보인다. 제한 검사는 `crates/avocet-hir/src/lower.rs`의 `trait_impls`를 타입 이름으로 찾는데, 내장 타입의 구현이 같은 이름으로 등록되지 않는 것으로 보인다.
- 근거: 위 재현 결과. 소스에서 원인을 끝까지 추적하지는 않았다. 소스 경로는 Avocet 컴파일러 저장소의 커밋 `569390a` 기준이다.
- 명세 근거: 문법의 `ImplDecl`은 `impl [Path "for"] Type`으로 모든 타입을 받는다. §2는 제네릭 제한을 만족하는 타입으로 구현 여부만 요구한다.

## 범위

### 포함

- 위 증상의 수정과 회귀 케이스 통과.

### 제외

- 이 문서에 적지 않은 새 문법이나 의미론의 추가.

## 관련 계약과 설계

- 명세: [압축 명세](../../spec/avocet-spec.md)
- 기존 회귀 케이스: [`testset/defects/builtin_type_trait_impl.avo`](../../../testset/defects/builtin_type_trait_impl.avo)

## 수정 계획

1. [x] 가설로 적은 원인을 디버거나 중간 표현 출력으로 확인하고 다른 백엔드의 영향을 조사한다.
2. [x] 내장 타입의 구현을 등록하고, 내장 메서드에 없는 이름은 트레이트 구현에서 찾는다.
3. [x] JIT, Debug, LLVM Release, WASM의 결과가 같은지 확인한다.
4. [x] 관련 문서와 이 계획의 결과를 갱신한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 재현 사례 | `language_defect_cases_e2e`의 `builtin_type_trait_impl` | JIT, Debug, LLVM Release, WASM에서 기대 결과와 일치 | 통과 |
| 관련 회귀 | `avocet-hir`의 `defect_rules_tests`, `language_defect_cases_e2e`의 `edges::trait_targets`(JIT, Debug, LLVM Release, WASM)와 `edges::trait_std_targets`(네이티브) | 모두 통과 | 통과 |
| 관련 회귀 | `avocet-hir`, `avocet-mir`, `avocet-codegen-cranelift`, `avocet-codegen-mlir`, `avocet-mcp`, `avocet-lsp`의 전체 테스트 | 모두 통과 | 통과 |

## 결과

가설대로 타입 이름이 있는 대상만 등록한 것이 원인이었다. 이름으로 찾는 방식은 다른 두 경우도 막고 있었다. 타입 인자를 정한 구현(`impl Tag for Box<i64>`)은 백엔드가 거부했고, 다른 모듈의 타입에 다른 모듈의 트레이트를 구현하면 네이티브가 `E4017`로 거부했다. 원인이 같아 함께 고쳤다.

이제 구현을 대상 타입 전체로 비교한다. 이름으로 찾을 수 없는 구현의 메서드는 수신자를 첫 인자로 받는 함수로 만든다. 모듈 간 호출과 제네릭 인스턴스는 기존 함수 경로를 쓰므로 백엔드에는 새 규칙이 없다. 설계는 [제네릭과 타입 추론](../../design/frontend/generics-and-type-inference.md)에 적었다.

2단계에서 다음 규칙을 정해 명세에 적었다. 이름이 같으면 내장 메서드가 앞선다. 트레이트 없는 내장 타입의 메서드와 모든 타입에 대한 구현은 선언에서 `E4001`로 거부한다. 전에는 선언이 통과하고 호출이 실패했다. 서로 다른 모듈이 같은 타입에 같은 트레이트를 구현하면 `E4004`다.

구현의 제약도 이제 검사한다. `impl<T: A> A for [T]`가 있을 때 `[f64]`는 `f64`가 `A`를 구현해야 `A`를 만족한다. 전에는 만족한다고 판단한 뒤 코드 생성이 실패했다.
