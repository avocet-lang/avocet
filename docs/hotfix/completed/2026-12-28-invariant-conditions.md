# Hotfix: 네이티브가 여러 종류의 불변식을 거부함

상태: `completed` | 담당: `Claude` | 작성일: `2026-12-28` | 완료일: `2026-12-30`

심각도: `S4` | 진단 항목: `CON-2` | 대상: Avocet 0.1.7, Windows x86-64

## 문제

### 현재 동작

리스트 길이, `f32`, 문자열 순서, 옵션, 튜플 원소, 중첩 필드, enum을 쓰는 불변식이 있으면 그 구조체를 만들 수 없다. `E4017`은 불변식이 아니라 생성 위치를 가리켜 원인을 알기 어렵다.

### 기대 동작

불변식을 검사한다.

### 재현

케이스: [`testset/defects/invariant_conditions.avo`](../../../testset/defects/invariant_conditions.avo)

```avocet
struct Range {
    low: i64
    high: i64
}

struct Batch {
    items: [i64]
    invariant items.len <= 2
}

struct Window {
    range: Range
    invariant range.low <= range.high
}

test "an invariant can read a list length" {
    let batch = Batch { items: [1, 2] }
    assert batch.items.len == 2
}

test "an invariant can read a nested field" {
    let window = Window { range: Range { low: 1, high: 3 } }
    assert window.range.high == 3
}

test "a broken list length invariant traps" {
    let batch = Batch { items: [1, 2, 3] }
    assert batch.items.len == 3
}
```

```text
avocet test --offline testset/defects/invariant_conditions.avo
```

```text
test "an invariant can read a list length" ... FAILED
test "an invariant can read a nested field" ... FAILED
test "a broken list length invariant traps" ... FAILED
error[E4017]: Native code for 'x86_64-pc-windows-msvc' does not support this operation producing 'Batch' in this test yet.
  --> invariant_conditions.avo:17:17
   | let batch = Batch { items: [1, 2] }
   = not supported by native code generation
error[E4017]: Native code for 'x86_64-pc-windows-msvc' does not support this operation producing 'Window' in this test yet.
  --> invariant_conditions.avo:22:18
   | let window = Window { range: Range { low: 1, high: 3 } }
   = not supported by native code generation
```

케이스의 테스트 본문을 `main`으로 옮겨 네이티브로 실행한 결과다.

| 명령 | 결과 |
| --- | --- |
| `avocet check` | E4017 |
| `avocet run` (Debug) | E4017 |

## 영향과 원인

- 영향받는 타깃: 위 표에서 확인한 네이티브 경로. LLVM Release는 확인하지 않았다. WASM은 확인하지 않았다.
- 원인 판단(확인): `crates/avocet-codegen-cranelift/src/support/ownership.rs`의 `native_invariants`가 허용한 식 목록에 이 조건들이 없다. 의도한 부분 구현이지만 명세의 네이티브 제한에는 없다.
- 근거: 위 재현 결과와 컴파일러 소스. 소스 경로는 Avocet 컴파일러 저장소 기준이다.
- 명세 근거: §5: `invariant <expr>`는 생성과 필드 대입에서 검사한다. 지원하지 않는 조건을 `E4017`로 거부한다는 제한은 WASM에만 적혀 있다.

## 범위

### 포함

- 위 증상의 수정과 회귀 케이스 통과.

### 제외

- 이 문서에 적지 않은 새 문법이나 의미론의 추가.

## 관련 계약과 설계

- 명세: [압축 명세](../../spec/avocet-spec.md)
- 기존 회귀 케이스: [`testset/defects/invariant_conditions.avo`](../../../testset/defects/invariant_conditions.avo)

## 수정 계획

1. [x] 원인이 소스와 일치하는지 다시 확인하고 다른 백엔드의 영향을 조사한다.
2. [x] 불변식을 본문과 같은 하강으로 검사한다. 남는 제한은 명세에 적고 `E4017`이 불변식 위치와 이유를 가리키게 한다.
3. [x] JIT, Debug, LLVM Release, WASM의 결과가 같은지 확인한다.
4. [x] 관련 문서와 이 계획의 결과를 갱신한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 재현 사례 | `language_defect_cases_e2e`의 `invariant_conditions` | JIT, Debug, LLVM Release, WASM에서 기대 결과와 일치 | 통과 |
| 관련 회귀 | `language_defect_cases_e2e`의 `edges::invariant_conditions`, `edges::invariant_modules`, `defect_rules_tests`의 `invariant_conditions_follow_the_rules_of_contract_clauses`, `incremental_value_eq_tests`의 `a_new_invariant_recompiles_the_functions_that_check_it`, `packages_modules_and_imported_invariants_e2e`의 `transitive_record_update_emits_invariants` | 모두 통과 | 통과 |
| 관련 회귀 | `avocet-hir`, `avocet-mir`, `avocet-codegen-cranelift`, `avocet-codegen-mlir`, `avocet-mcp`, `avocet-lsp`의 전체 테스트와 `avocet-cli`에서 계약, 제네릭, 모듈, 메모리, JSON, WASM, FFI를 다루는 테스트 파일 | 모두 통과 | 통과 |

## 결과

문서의 가설이 맞았다. Cranelift의 `native_invariants`와 MLIR의 하강기가 조건식을 각각 따로 해석했고, 해석기가 모르는 식이 있으면 구조체 생성을 거부했다.

식 목록을 늘리면 두 해석기와 본문의 의미가 다시 갈라질 수 있어 해석기를 없앴다. 조건을 `requires`와 같은 방식의 함수로 만들고, 레코드를 만들거나 바꾸는 CFG가 이 함수를 호출한다. 그래서 조건은 계약식의 규칙(`E4030`)을 따르고 네 백엔드의 결과가 같다.

검사 지점의 누락도 고쳤다. 이전에는 필드에 직접 대입할 때만 그 레코드를 검사했다. `b.items.push(x)`, 중첩 레코드의 필드 대입, 리스트 원소나 맵 엔트리 안의 변경은 바깥 레코드의 불변식을 깨뜨려도 지나갔다. 이제 바뀐 자리를 포함하는 레코드를 모두 검사한다. 대신 함수의 진입과 반환에서 하던 검사는 없앴다. 값을 바꾸는 모든 자리에서 검사하므로 조건이 깨진 레코드가 함수에 전달되지 않는다. 호스트가 값을 만드는 WASM export의 진입 검사는 남겼다.

증분 빌드의 함수 지문은 불변식을 포함하지 않아, 불변식을 추가해도 레코드를 만드는 함수가 다시 컴파일되지 않았다. 지문에 불변식 함수의 이름과 조건 원문을 넣었다.

필드를 3억 번 갱신하는 프로그램의 실행 시간은 이전 빌드와 같다(Debug 약 833 ms, Release 약 162 ms).
