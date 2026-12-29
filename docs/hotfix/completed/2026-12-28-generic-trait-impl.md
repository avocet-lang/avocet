# Hotfix: 타입 매개변수가 있는 트레이트를 구현할 수 없음

상태: `completed` | 담당: `Claude` | 작성일: `2026-12-28` | 완료일: `2026-12-29`

심각도: `S4` | 진단 항목: `IMP-1` | 대상: Avocet 0.1.7, Windows x86-64

## 문제

### 현재 동작

`trait Convert<T>`는 선언할 수 있지만 `impl Convert<str> for Celsius`는 `E4001`로 거부된다. 진단은 반환 타입이 `str`인데 `T`여야 한다고 알린다.

### 기대 동작

`T`를 `str`로 바꾼 시그니처와 비교해 구현을 받아들인다.

### 재현

케이스: [`testset/defects/generic_trait_impl.avo`](../../../testset/defects/generic_trait_impl.avo)

```avocet
trait Convert<T> {
    fn convert(self) -> T
}

struct Celsius {
    degrees: i64
}

impl Convert<str> for Celsius {
    fn convert(self) -> str {
        return "{self.degrees}C"
    }
}

test "a generic trait is implemented with a type argument" {
    assert Celsius { degrees: 20 }.convert() == "20C"
}
```

```text
avocet test --offline testset/defects/generic_trait_impl.avo
```

```text
error[E4001]: Return type of method 'convert' in 'impl Convert for Celsius' is 'str', expected 'T'.
  --> generic_trait_impl.avo:10:8
   | fn convert(self) -> str {
   = expected return type 'T'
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
trait ConvertToText {
    fn convert(self) -> str
}

struct Celsius {
    degrees: i64
}

impl ConvertToText for Celsius {
    fn convert(self) -> str {
        return "{self.degrees}C"
    }
}

test "workaround" {
    assert Celsius { degrees: 20 }.convert() == "20C"
}
```

## 영향과 원인

- 영향받는 타깃: 위 표에서 확인한 네이티브 경로. LLVM Release는 확인하지 않았다. WASM은 확인하지 않았다.
- 원인 판단(확인): `crates/avocet-hir/src/lower.rs`의 구현 검사가 `Self`만 대상 타입으로 치환하고, 트레이트 경로에 적은 타입 인자는 치환하지 않는다.
- 근거: 위 재현 결과와 컴파일러 소스. 소스 경로는 Avocet 컴파일러 저장소의 커밋 `569390a` 기준이다.
- 명세 근거: §2 타입 추론 규칙은 제네릭 선언의 타입 인자를 다루고, 문법의 `TraitDecl`은 `trait IDENT [GenericParams]`이다. 제네릭 트레이트를 금지하는 규칙은 없다.

## 범위

### 포함

- 위 증상의 수정과 회귀 케이스 통과.

### 제외

- 이 문서에 적지 않은 새 문법이나 의미론의 추가.

## 관련 계약과 설계

- 명세: [압축 명세](../../spec/avocet-spec.md)
- 기존 회귀 케이스: [`testset/defects/generic_trait_impl.avo`](../../../testset/defects/generic_trait_impl.avo)

## 수정 계획

1. [x] 원인이 소스와 일치하는지 다시 확인하고 다른 백엔드의 영향을 조사한다.
2. [x] 트레이트의 타입 매개변수를 구현의 타입 인자로 치환한 뒤 시그니처를 비교한다. 같은 타입에 `Convert<str>`과 `Convert<i64>`를 함께 구현할 때의 규칙도 정한다.
3. [x] JIT, Debug, LLVM Release, WASM의 결과가 같은지 확인한다.
4. [x] 관련 문서와 이 계획의 결과를 갱신한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 재현 사례 | `language_defect_cases_e2e`의 `generic_trait_impl` | JIT, Debug, LLVM Release, WASM에서 기대 결과와 일치 | 통과 |
| 관련 회귀 | `avocet-hir`의 `defect_rules_tests`, `language_defect_cases_e2e`의 `edges::generic_traits`(JIT, Debug, LLVM Release, WASM) | 모두 통과 | 통과 |

## 결과

구현 검사가 `Self`만 치환한 것이 원인이었다. 이제 트레이트의 타입 매개변수도 구현에 적은 타입 인자로 치환해 시그니처를 비교한다.

2단계의 규칙은 다음과 같이 정했다. 한 타입은 타입 인자가 달라도 같은 트레이트를 한 번만 구현한다. 메서드 이름이 같아 호출을 구분할 수 없기 때문이며, 두 번째 구현은 기존 중복 검사가 `E4004`로 거부한다. 제약 문법에는 타입 인자를 쓸 자리가 없다. 제약으로 쓴 제네릭 트레이트의 메서드는 반환 타입을 정할 수 없으므로 `E4003`으로 거부한다.

[`generic_traits.avo`](../../../crates/avocet-cli/tests/defect_edges/generic_traits.avo)가 매개변수가 둘인 트레이트와 `impl<T> Combine<T, Box<T>> for Box<T>`를 네 백엔드에서, [`defect_rules_tests.rs`](../../../crates/avocet-hir/tests/defect_rules_tests.rs)가 다섯 진단을 확인한다.
