# Hotfix: 구조체와 enum의 타입 매개변수 제한을 검사하지 않음

상태: `draft` | 담당: `미정` | 작성일: `2026-12-28`

심각도: `S3` | 진단 항목: `IMP-2` | 대상: Avocet 0.1.7, Windows x86-64

## 문제

### 현재 동작

`struct Ranked<T: Score>`에 `Score`를 구현하지 않은 `i64`를 넣어도 `check`와 실행이 모두 통과한다. 타입 표기 `Ranked<i64>`와 enum도 같다. 제네릭 함수의 제한은 `E4014`로 검사한다.

### 기대 동작

제한을 만족하지 않는 타입 인자를 `E4014`로 거부한다.

### 재현

케이스: [`testset/defects/type_parameter_bounds.avo`](../../testset/defects/type_parameter_bounds.avo)

```avocet
trait Score {
    fn score(self) -> i64
}

struct Ranked<T: Score> {
    item: T
}

test "a struct type argument must satisfy its bound" {
    let ranked = Ranked { item: 1 }
    assert ranked.item == 1
}
```

```text
avocet test --offline testset/defects/type_parameter_bounds.avo
```

```text
test "a struct type argument must satisfy its bound" ... ok
(오류 없이 끝남)
```

거부해야 할 프로그램이 통과한다.

`run`은 케이스의 테스트 본문을 `main`으로 옮겨 실행한 결과다.

| 명령 | 결과 |
| --- | --- |
| `avocet check` | 통과 |
| `avocet test` (JIT) | 통과 |
| `avocet run` (Debug) | 통과 |
| `avocet run --release` | 통과 |
| `avocet test`, 소스 `569390a` 빌드 | 통과 |

## 영향과 원인

- 영향받는 타깃: 위 표에서 확인한 네이티브 경로. WASM은 확인하지 않았다.
- 원인 판단(확인): `E4014`를 내는 제한 검사는 `crates/avocet-hir/src/lower.rs`의 함수 호출 경로에만 있다. 구조체 리터럴, enum 생성, 타입 표기는 선언의 제한을 확인하지 않는다.
- 근거: 위 재현 결과와 컴파일러 소스. 소스 경로는 Avocet 컴파일러 저장소의 커밋 `569390a` 기준이다.
- 명세 근거: §2: “A bound of another module's generic function … is checked against that module's trait”. 문법의 `GenericParam`은 구조체와 enum에도 제한을 허용한다.

## 범위

### 포함

- 위 증상의 수정과 회귀 케이스 통과.

### 제외

- 이 문서에 적지 않은 새 문법이나 의미론의 추가.

## 관련 계약과 설계

- 명세: [압축 명세](../spec/avocet-spec.md)
- 기존 회귀 케이스: [`testset/defects/type_parameter_bounds.avo`](../../testset/defects/type_parameter_bounds.avo)

## 수정 계획

1. [ ] 원인이 소스와 일치하는지 다시 확인하고 다른 백엔드의 영향을 조사한다.
2. [ ] 타입 인자가 정해지는 모든 위치(타입 표기, 구조체 리터럴, enum 생성)에서 선언의 제한을 검사한다.
3. [ ] JIT, Debug, LLVM Release, WASM의 결과가 같은지 확인한다.
4. [ ] 관련 문서와 이 계획의 결과를 갱신한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 재현 사례 | `avocet run --offline -- testset/defects` | `E4014`로 컴파일을 거부 | 미실행 |
| 관련 회귀 | `avocet run --offline`과 컴파일러 저장소의 테스트 | 기존 케이스 모두 통과 | 미실행 |

## 결과

구현 전이다.
