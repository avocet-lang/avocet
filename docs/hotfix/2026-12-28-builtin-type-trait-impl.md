# Hotfix: 내장 타입에 구현한 트레이트의 메서드를 호출할 수 없음

상태: `draft` | 담당: `미정` | 작성일: `2026-12-28`

심각도: `S4` | 진단 항목: `IMP-1` | 대상: Avocet 0.1.7, Windows x86-64

## 문제

### 현재 동작

`impl Doubled for i64`는 오류 없이 선언된다. 그러나 `n.doubled()`는 `E4008`, `T: Doubled` 제한에 넘기면 `E4014`가 된다. `str`과 `[i64]`도 같다.

### 기대 동작

구현한 메서드를 호출하고 제한도 만족한다. 지원하지 않는다면 `impl` 선언에서 거부해야 한다.

### 재현

케이스: [`testset/defects/builtin_type_trait_impl.avo`](../../testset/defects/builtin_type_trait_impl.avo)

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

- 명세: [압축 명세](../spec/avocet-spec.md)
- 기존 회귀 케이스: [`testset/defects/builtin_type_trait_impl.avo`](../../testset/defects/builtin_type_trait_impl.avo)

## 수정 계획

1. [ ] 가설로 적은 원인을 디버거나 중간 표현 출력으로 확인하고 다른 백엔드의 영향을 조사한다.
2. [ ] 내장 타입의 구현을 등록하고, 내장 메서드에 없는 이름은 트레이트 구현에서 찾는다.
3. [ ] JIT, Debug, LLVM Release, WASM의 결과가 같은지 확인한다.
4. [ ] 관련 문서와 이 계획의 결과를 갱신한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 재현 사례 | `avocet run --offline -- testset/defects` | 컴파일 성공, “a trait method is callable on an integer” 통과, “a built-in type satisfies a trait bound” 통과 | 미실행 |
| 관련 회귀 | `avocet run --offline`과 컴파일러 저장소의 테스트 | 기존 케이스 모두 통과 | 미실행 |

## 결과

구현 전이다.
