# Hotfix: 값이 없는 variant에 타입 인자를 적을 수 없음

상태: `draft` | 담당: `미정` | 작성일: `2026-12-28`

심각도: `S4` | 진단 항목: `IMP-3` | 대상: Avocet 0.1.7, Windows x86-64

## 문제

### 현재 동작

`Slot.Full<i64>(5)`는 통과하지만 `Slot.Empty<i64>`는 `E4001`로 거부한다. 진단은 제네릭 함수만 타입 인자를 받을 수 있다고 알린다.

### 기대 동작

`Slot.Empty<i64>`를 `Slot<i64>` 타입의 값으로 읽는다.

### 재현

케이스: [`testset/defects/unit_variant_type_argument.avo`](../../testset/defects/unit_variant_type_argument.avo)

```avocet
enum Slot<T> {
    Full(T)
    Empty
}

fn is_empty<T>(slot: Slot<T>) -> bool {
    return match slot {
        Slot.Full(_) => false
        Slot.Empty => true
    }
}

test "a unit variant accepts explicit type arguments" {
    let slot = Slot.Empty<i64>
    assert is_empty(slot)
}
```

```text
avocet test --offline testset/defects/unit_variant_type_argument.avo
```

```text
error: Cranelift JIT failed: native code generation does not support a parameter of type 'Slot<T>' (T: missing concrete record or enum definition) in 'is_empty__T' yet
```

`run`은 케이스의 테스트 본문을 `main`으로 옮겨 실행한 결과다.

| 명령 | 결과 |
| --- | --- |
| `avocet check` | `E4001` |
| `avocet test` (JIT) | 위치와 코드 없는 내부 오류 |
| `avocet run` (Debug) | `E4001` |
| `avocet test`, 소스 `569390a` 빌드 | 위치와 코드 없는 내부 오류 |

### 우회 방법

다음 코드는 같은 컴파일러에서 통과한다.

```avocet
enum Slot<T> {
    Full(T)
    Empty
}

fn is_empty<T>(slot: Slot<T>) -> bool {
    return match slot {
        Slot.Full(_) => false
        Slot.Empty => true
    }
}

test "workaround" {
    let slot: Slot<i64> = Slot.Empty
    assert is_empty(slot)
}
```

## 영향과 원인

- 영향받는 타깃: 위 표에서 확인한 네이티브 경로. LLVM Release는 확인하지 않았다. WASM은 확인하지 않았다.
- 원인 판단(확인): `crates/avocet-hir/src/lower.rs`의 `check_instantiate`가 호출이 아닌 `이름<타입>`을 제네릭 함수 값으로만 처리하고, enum의 variant는 찾지 않는다.
- 근거: 위 재현 결과와 컴파일러 소스. 소스 경로는 Avocet 컴파일러 저장소의 커밋 `569390a` 기준이다.
- 명세 근거: §2: “The same holds for generic enum variants (`Node.Text("x")`, `Node.Empty`) …; annotate the binding or write the type arguments”.

## 범위

### 포함

- 위 증상의 수정과 회귀 케이스 통과.

### 제외

- 이 문서에 적지 않은 새 문법이나 의미론의 추가.

## 관련 계약과 설계

- 명세: [압축 명세](../spec/avocet-spec.md)
- 기존 회귀 케이스: [`testset/defects/unit_variant_type_argument.avo`](../../testset/defects/unit_variant_type_argument.avo)

## 수정 계획

1. [ ] 원인이 소스와 일치하는지 다시 확인하고 다른 백엔드의 영향을 조사한다.
2. [ ] `check_instantiate`에서 대상이 enum variant이면 타입 인자를 enum에 적용한다.
3. [ ] JIT, Debug, LLVM Release, WASM의 결과가 같은지 확인한다.
4. [ ] 관련 문서와 이 계획의 결과를 갱신한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 재현 사례 | `avocet run --offline -- testset/defects` | 컴파일 성공, “a unit variant accepts explicit type arguments” 통과 | 미실행 |
| 관련 회귀 | `avocet run --offline`과 컴파일러 저장소의 테스트 | 기존 케이스 모두 통과 | 미실행 |

## 결과

구현 전이다.
