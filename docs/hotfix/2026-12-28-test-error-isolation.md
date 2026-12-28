# Hotfix: 오류가 있는 테스트 하나 때문에 다른 테스트까지 실행되지 않음

상태: `draft` | 담당: `미정` | 작성일: `2026-12-28`

심각도: `S5` | 진단 항목: `IMP-12` | 대상: Avocet 0.1.7, Windows x86-64

## 문제

### 현재 동작

테스트 안의 오류에 클로저나 제네릭 함수의 특수화가 함께 있으면 `avocet test`가 위치와 코드 없는 내부 오류로 끝난다. 정상 테스트도 실행하지 않는다. `avocet check`는 같은 파일에서 올바른 `E4008`을 낸다.

### 기대 동작

오류가 있는 테스트만 `E4008`로 실패하고 나머지는 실행된다.

### 재현

케이스: 없음. 러너는 빌드 단계의 오류로 판정하므로 `avocet test`에서만 나타나는 이 차이를 표현하지 못한다.

```avocet
test "a valid test still runs" {
    assert 1 + 1 == 2
}

test "an unknown method fails alone" {
    let items = [1].flat_map(|x| [x])
}
```

```text
avocet test --offline isolation.avo
```

```text
error: Cranelift JIT failed: native code generation does not support a parameter of type '<error>' (<error>: type is unresolved) in '$closure$0' yet
```

위 코드를 `isolation.avo`로 저장해 실행한다. 소스 `569390a` 빌드에서도 같다.

## 영향과 원인

- 영향받는 타깃: `avocet test`의 JIT 실행. LLVM Release는 확인하지 않았다. WASM은 확인하지 않았다.
- 원인 판단(확인): `crates/avocet-cli/src/test_isolation.rs`는 오류가 있는 테스트를 `tests` 목록에서만 지운다. 그 테스트가 만든 클로저 함수와 특수화된 함수는 프로그램에 남아 코드 생성 단계에서 실패한다. 클로저가 없는 오류(`[1].zork()`)는 정상적으로 격리된다.
- 근거: 위 재현 결과와 컴파일러 소스. 소스 경로는 Avocet 컴파일러 저장소의 커밋 `569390a` 기준이다.
- 명세 근거: §5: “A test that does not compile … fails alone with its diagnostic; the other tests still run”.

## 범위

### 포함

- 위 증상의 수정과 컴파일러 저장소의 회귀 테스트.

### 제외

- 이 문서에 적지 않은 새 문법이나 의미론의 추가.

## 관련 계약과 설계

- 명세: [압축 명세](../spec/avocet-spec.md)
- 기존 회귀 케이스: 없음. 러너는 빌드 단계의 오류로 판정하므로 `avocet test`에서만 나타나는 이 차이를 표현하지 못한다.

## 수정 계획

1. [ ] 원인이 소스와 일치하는지 다시 확인하고 다른 백엔드의 영향을 조사한다.
2. [ ] 테스트를 지울 때 그 테스트에서만 도달하는 함수도 함께 지우거나, 오류가 있는 본문에서는 클로저와 특수화를 만들지 않는다.
3. [ ] JIT, Debug, LLVM Release, WASM의 결과가 같은지 확인한다.
4. [ ] 관련 문서와 이 계획의 결과를 갱신한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 재현 사례 | `avocet test --offline isolation.avo` | 첫 테스트는 통과, 두 번째 테스트만 `E4008`로 실패 | 미실행 |
| 관련 회귀 | `avocet run --offline`과 컴파일러 저장소의 테스트 | 기존 케이스 모두 통과 | 미실행 |

## 결과

구현 전이다.
