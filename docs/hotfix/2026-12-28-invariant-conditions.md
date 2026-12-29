# Hotfix: 네이티브가 여러 종류의 불변식을 거부함

상태: `draft` | 담당: `미정` | 작성일: `2026-12-28`

심각도: `S4` | 진단 항목: `CON-2` | 대상: Avocet 0.1.7, Windows x86-64

## 문제

### 현재 동작

리스트 길이, `f32`, 문자열 순서, 옵션, 튜플 원소, 중첩 필드, enum을 쓰는 불변식이 있으면 그 구조체를 만들 수 없다. `E4017`은 불변식이 아니라 생성 위치를 가리켜 원인을 알기 어렵다.

### 기대 동작

불변식을 검사한다.

### 재현

케이스: [`testset/defects/invariant_conditions.avo`](../../testset/defects/invariant_conditions.avo)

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

- 명세: [압축 명세](../spec/avocet-spec.md)
- 기존 회귀 케이스: [`testset/defects/invariant_conditions.avo`](../../testset/defects/invariant_conditions.avo)

## 수정 계획

1. [ ] 원인이 소스와 일치하는지 다시 확인하고 다른 백엔드의 영향을 조사한다.
2. [ ] 불변식을 본문과 같은 하강으로 검사한다. 남는 제한은 명세에 적고 `E4017`이 불변식 위치와 이유를 가리키게 한다.
3. [ ] JIT, Debug, LLVM Release, WASM의 결과가 같은지 확인한다.
4. [ ] 관련 문서와 이 계획의 결과를 갱신한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 재현 사례 | `avocet run --offline -- testset/defects` | 컴파일 성공, “an invariant can read a list length” 통과, “an invariant can read a nested field” 통과, “a broken list length invariant traps” `E3014` | 미실행 |
| 관련 회귀 | `avocet run --offline`과 컴파일러 저장소의 테스트 | 기존 케이스 모두 통과 | 미실행 |

## 결과

구현 전이다.
