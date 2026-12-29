# Hotfix: 서로 다른 `impl` 블록의 중복 메서드를 `E4017`로 보고함

상태: `completed` | 담당: `Claude` | 작성일: `2026-12-28` | 완료일: `2026-12-29`

심각도: `S5` | 진단 항목: `IMP-1` | 대상: Avocet 0.1.7, Windows x86-64

## 문제

### 현재 동작

한 `impl` 블록 안의 중복은 `E4004`로 거부하지만, 블록을 나누면 네이티브 코드가 본문을 지원하지 않는다는 `E4017`이 나온다. 같은 트레이트를 두 번 구현해도 같다. 진단은 원인인 중복을 언급하지 않는다.

### 기대 동작

두 번째 정의를 가리키는 `E4004`로 거부한다.

### 재현

케이스: [`testset/defects/duplicate_impl_method.avo`](../../../testset/defects/duplicate_impl_method.avo)

```avocet
struct Counter {
    value: i64
}

impl Counter {
    fn read(self) -> i64 {
        return self.value
    }
}

impl Counter {
    fn read(self) -> i64 {
        return self.value + 1
    }
}

test "a method is defined once per type" {
    assert Counter { value: 1 }.read() == 1
}
```

```text
avocet test --offline testset/defects/duplicate_impl_method.avo
```

```text
error: Cranelift JIT failed: native code generation does not support 'read' yet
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
- 원인 판단(확인): `crates/avocet-hir/src/lower.rs`의 중복 검사(`seen_methods`)가 `impl` 블록마다 새로 시작한다. 다른 블록의 같은 이름은 검사하지 않아 코드 생성까지 간다.
- 근거: 위 재현 결과와 컴파일러 소스. 소스 경로는 Avocet 컴파일러 저장소의 커밋 `569390a` 기준이다.
- 명세 근거: §2 Current backend limitations: `E4017`은 백엔드가 지원하지 않는 값과 연산의 코드다. 컴파일러의 진단 목록은 중복 정의를 `E4004`로 정한다.

## 범위

### 포함

- 위 증상의 수정과 회귀 케이스 통과.

### 제외

- 이 문서에 적지 않은 새 문법이나 의미론의 추가.

## 관련 계약과 설계

- 명세: [압축 명세](../../spec/avocet-spec.md)
- 기존 회귀 케이스: [`testset/defects/duplicate_impl_method.avo`](../../../testset/defects/duplicate_impl_method.avo)

## 수정 계획

1. [x] 원인이 소스와 일치하는지 다시 확인하고 다른 백엔드의 영향을 조사한다.
2. [x] 타입 단위로 고유 메서드 이름을 모으고, 같은 트레이트의 중복 구현도 선언 단계에서 거부한다.
3. [x] JIT, Debug, LLVM Release, WASM의 결과가 같은지 확인한다.
4. [x] 관련 문서와 이 계획의 결과를 갱신한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 재현 사례 | `language_defect_cases_e2e`의 `duplicate_impl_method` | JIT, Debug, LLVM Release, WASM에서 기대 결과와 일치 | 통과 |
| 관련 회귀 | `avocet-hir`의 `defect_rules_tests` | 모두 통과 | 통과 |

## 결과

중복 검사가 `impl` 블록 안에서만 이름을 모았다. 선언 단계에서 고유 메서드는 대상 타입이 겹치는 블록끼리, 트레이트 구현은 같은 트레이트끼리 비교한다. 제네릭 대상은 타입 매개변수를 와일드카드로 보므로 `impl<T> B<T>`와 `impl B<i64>`는 겹치고 `B<i64>`와 `B<str>`는 겹치지 않는다. [`defect_rules_tests.rs`](../../../crates/avocet-hir/tests/defect_rules_tests.rs)가 이 경우를 확인한다.

다른 트레이트의 같은 이름 메서드는 [트레이트 메서드 이름 중복](../2026-12-28-trait-method-name-overlap.md)에서 다룬다.
