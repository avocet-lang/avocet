# Hotfix: `[T?]`와 `Pool<T?>`에 `T` 값을 넣을 수 없음

상태: `completed` | 담당: `Claude` | 작성일: `2026-12-28` | 완료일: `2026-12-29`

심각도: `S4` | 진단 항목: `IMP-7` | 대상: Avocet 0.1.7, Windows x86-64

## 문제

### 현재 동작

`[i64?]` 리스트에 `push(3)`이나 `insert(0, 3)`을 호출하면 `E4017`이 된다. `Pool<i64?>`의 `insert`와 `set`도 같다. `push(Some(3))`과 `xs[0] = 3`은 통과한다.

### 기대 동작

인자를 `Some(3)`으로 감싸서 넣는다.

### 재현

케이스: [`testset/defects/optional_element_insertion.avo`](../../../testset/defects/optional_element_insertion.avo)

```avocet
test "push wraps a plain value" {
    let mut readings: [i64?] = [none]
    readings.push(3)
    assert readings == [none, Some(3)]
}

test "insert wraps a plain value" {
    let mut readings: [i64?] = [none]
    readings.insert(0, 3)
    assert readings == [Some(3), none]
}

test "a pool wraps a plain value" {
    let mut pool = Pool.new<i64?>()
    let id = pool.insert(3)
    assert pool.get(id) == Some(Some(3))
}
```

```text
avocet test --offline testset/defects/optional_element_insertion.avo
```

```text
test "push wraps a plain value" ... FAILED
test "insert wraps a plain value" ... FAILED
test "a pool wraps a plain value" ... FAILED
error[E4017]: Native code for 'x86_64-pc-windows-msvc' does not support the call 'readings.push' in this test yet.
  --> optional_element_insertion.avo:3:5
   | readings.push(3)
   = not supported by native code generation
error[E4017]: Native code for 'x86_64-pc-windows-msvc' does not support the call 'readings.insert' in this test yet.
  --> optional_element_insertion.avo:9:5
   | readings.insert(0, 3)
   = not supported by native code generation
```

`run`은 케이스의 테스트 본문을 `main`으로 옮겨 실행한 결과다.

| 명령 | 결과 |
| --- | --- |
| `avocet check` | `E4017` |
| `avocet test` (JIT) | `E4017` |
| `avocet run` (Debug) | `E4017` |
| `avocet test`, 소스 `569390a` 빌드 | `E4017` |

### 우회 방법

다음 코드는 같은 컴파일러에서 통과한다.

```avocet
test "workaround" {
    let mut readings: [i64?] = [none]
    readings.push(Some(3))
    assert readings == [none, Some(3)]
}
```

## 영향과 원인

- 영향받는 타깃: 위 표에서 확인한 네이티브 경로. LLVM Release는 확인하지 않았다. WASM은 확인하지 않았다.
- 원인 판단(가설): 타입 검사는 `T`를 `T?` 인자로 받아들이지만(`crates/avocet-hir/src/lower/core_methods.rs`), 내장 메서드의 인자에는 감싸는 변환을 넣지 않아 코드 생성이 맞지 않는 타입을 받는 것으로 보인다.
- 근거: 위 재현 결과. 소스에서 원인을 끝까지 추적하지는 않았다. 소스 경로는 Avocet 컴파일러 저장소의 커밋 `569390a` 기준이다.
- 명세 근거: §2 Optional: “A `T` where a `T?` is expected (binding, argument, field, return, branch) becomes `Some(value)`”.

## 범위

### 포함

- 위 증상의 수정과 회귀 케이스 통과.

### 제외

- 이 문서에 적지 않은 새 문법이나 의미론의 추가.

## 관련 계약과 설계

- 명세: [압축 명세](../../spec/avocet-spec.md)
- 기존 회귀 케이스: [`testset/defects/optional_element_insertion.avo`](../../../testset/defects/optional_element_insertion.avo)

## 수정 계획

1. [x] 가설로 적은 원인을 디버거나 중간 표현 출력으로 확인하고 다른 백엔드의 영향을 조사한다.
2. [x] 내장 메서드의 인자에도 사용자 함수의 인자와 같은 변환을 적용한다.
3. [x] JIT, Debug, LLVM Release, WASM의 결과가 같은지 확인한다.
4. [x] 관련 문서와 이 계획의 결과를 갱신한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 재현 사례 | `language_defect_cases_e2e`의 `optional_element_insertion` | JIT, Debug, LLVM Release, WASM에서 기대 결과와 일치 | 통과 |
| 관련 회귀 | `avocet-hir`의 `defect_rules_tests`, `language_defect_cases_e2e`의 `edges::optional_insertions` | 모두 통과 | 통과 |

## 결과

원인은 가설대로였다. 내장 메서드의 인자 검사는 대입 가능 여부만 보고 변환을 넣지 않았다. 리스트 메서드가 함께 쓰는 `check_args`와 풀 메서드의 인자 검사에 사용자 함수와 같은 변환을 넣었다. [`optional_insertions.avo`](../../../crates/avocet-cli/tests/defect_edges/optional_insertions.avo)가 `insert`, `Pool.set`과 이미 옵션인 값을 네 백엔드에서 확인한다.
