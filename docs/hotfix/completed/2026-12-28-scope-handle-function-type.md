# Hotfix: 함수 타입 안의 `[TaskHandle<T>]`를 `E4017`로 보고함

상태: `completed` | 담당: `Claude` | 작성일: `2026-12-28` | 완료일: `2026-12-29`

심각도: `S5` | 진단 항목: `IMP-9` | 대상: Avocet 0.1.7, Windows x86-64

## 문제

### 현재 동작

매개변수 타입이 `fn(i64) -> [TaskHandle<i64>]`이면 네이티브 호출 규약이 시그니처를 지원하지 않는다는 `E4017`이 나온다. `[TaskHandle<i64>]`를 직접 쓰면 `E2044`다.

### 기대 동작

언어 규칙 위반이므로 모든 타깃에서 `E2044`로 거부한다.

### 재현

케이스: [`testset/defects/scope_handle_function_type.avo`](../../../testset/defects/scope_handle_function_type.avo)

```avocet
fn count(make: fn(i64) -> [TaskHandle<i64>]) -> i64 {
    return 1
}

test "a function type cannot store task handles" {
    assert true
}
```

```text
avocet test --offline testset/defects/scope_handle_function_type.avo
```

```text
error: Cranelift JIT failed: native code generation does not support a parameter of type 'fn(i64) -> [TaskHandle<i64>]' (fn(i64) -> [TaskHandle<i64>]: function signature is not supported by the native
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
- 원인 판단(가설): 선언의 저장 위치를 검사하는 단계가 함수 타입의 매개변수와 반환 타입 안으로 들어가지 않는 것으로 보인다.
- 근거: 위 재현 결과. 소스에서 원인을 끝까지 추적하지는 않았다. 소스 경로는 Avocet 컴파일러 저장소의 커밋 `569390a` 기준이다.
- 확인한 원인: `release_plan.rs`의 `find_stored_scoped`가 `Ty::Fn`을 검색하지 않는다. HIR의 `E2044`·`E6010` 검사는 모두 이 함수를 쓴다.
- 명세 근거: §3 규칙 8: “None of them can be stored in … list … at any nesting depth”, “task types `E2044`”, “This is a language rule, not a backend limit”.

## 범위

### 포함

- 위 증상의 수정과 회귀 케이스 통과.

### 제외

- 이 문서에 적지 않은 새 문법이나 의미론의 추가.

## 관련 계약과 설계

- 명세: [압축 명세](../../spec/avocet-spec.md)
- 기존 회귀 케이스: [`testset/defects/scope_handle_function_type.avo`](../../../testset/defects/scope_handle_function_type.avo)

## 수정 계획

1. [x] 가설로 적은 원인을 디버거나 중간 표현 출력으로 확인하고 다른 백엔드의 영향을 조사한다.
2. [x] 저장 검사가 함수 타입의 매개변수와 반환 타입도 재귀적으로 확인하게 한다. FFI 타입(`E6010`)도 함께 확인한다.
3. [x] JIT, Debug, LLVM Release, WASM의 결과가 같은지 확인한다.
4. [x] 관련 문서와 이 계획의 결과를 갱신한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 재현 사례 | `language_defect_cases_e2e`의 `scope_handle_function_type` | JIT, Debug, LLVM Release, WASM에서 기대 결과와 일치 | 통과 |
| 관련 회귀 | `avocet-mir`의 `release_plan_tests`와 `scoped_storage_tests` | 모두 통과 | 통과 |

## 결과

`find_stored_scoped`는 함수 타입을 호출의 설명으로만 보고 안쪽을 찾지 않았다. 이제 매개변수와 반환 타입마다 같은 검색을 한다. 핸들 자체를 받는 `fn(TaskScope)`는 저장이 아니므로 계속 허용한다.

기존 단위 테스트는 `fn(ffi.View<u8>?) -> i64`를 허용한다고 적었지만, 명세 §3 규칙 8은 옵션 안의 `ffi.View`를 어느 깊이에서도 거부한다. 명세를 따라 테스트를 고치고, [`release_plan_tests.rs`](../../../crates/avocet-mir/tests/release_plan_tests.rs)가 저장 형태마다 매개변수와 반환 위치를 확인하게 했다.
