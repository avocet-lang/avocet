# Hotfix: 오류가 있는 테스트 하나 때문에 다른 테스트까지 실행되지 않음

상태: `completed` | 담당: `Claude` | 작성일: `2026-12-28` | 완료일: `2026-12-30`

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

- 명세: [압축 명세](../../spec/avocet-spec.md)
- 기존 회귀 케이스: 없음. 러너는 빌드 단계의 오류로 판정하므로 `avocet test`에서만 나타나는 이 차이를 표현하지 못한다.

## 수정 계획

1. [x] 원인이 소스와 일치하는지 다시 확인하고 다른 백엔드의 영향을 조사한다.
2. [x] 테스트를 지울 때 그 테스트에서만 도달하는 함수도 함께 지우거나, 오류가 있는 본문에서는 클로저와 특수화를 만들지 않는다.
3. [x] JIT, Debug, LLVM Release, WASM의 결과가 같은지 확인한다.
4. [x] 관련 문서와 이 계획의 결과를 갱신한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 재현 사례 | `packages_modules_and_imported_invariants_e2e`의 `functions_generated_for_a_failing_test_do_not_stop_the_others`(파일 하나와 워크스페이스) | 기대 결과와 일치 | 통과 |
| 관련 회귀 | `avocet-cli`의 `packages_*`와 이름에 `isolat`, `filter`가 있는 테스트 | 모두 통과 | 통과. 병렬 실행에서 60초 제한에 걸린 `offline_builds_reuse_the_cache_until_a_package_source_changes`는 단독 실행에서 통과 |

## 결과

문서에 적은 원인이 맞았다. 오류가 있는 테스트를 MIR의 `tests` 목록에서만 지워, 그 테스트의 클로저, 태스크 함수, 특수화된 제네릭 함수가 `<error>` 타입인 채로 코드 생성까지 갔다. 다른 모듈에 요청한 제네릭 인스턴스도 그 모듈에 남았다.

도달하지 않는 함수를 찾아 지우는 대신, HIR에서 테스트를 지우고 MIR을 다시 만든다. 생성된 함수의 종류마다 도달 여부를 따로 판단할 필요가 없고, 워크스페이스에서는 제네릭 인스턴스를 처음부터 다시 모으므로 다른 모듈의 인스턴스도 사라진다. 다시 만드는 비용은 오류가 있을 때만 든다. 진단은 첫 번째 결과를 그대로 쓴다.

이 동작은 `avocet test`의 JIT 실행에만 있으므로 Debug, LLVM Release, WASM에는 영향이 없다. 테스트 밖의 오류는 명세대로 전체 실행을 멈춘다. 테스트의 호출 때문에 제네릭 함수 본문에서 난 오류도 여기에 속한다.
