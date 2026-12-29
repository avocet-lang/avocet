# Hotfix: `Result<T?, E>`에 `Ok(value)`를 넣으면 접근 위반이 발생함

상태: `completed` | 담당: `Claude` | 작성일: `2026-12-28` | 완료일: `2026-12-29`

심각도: `S1` | 진단 항목: `TYP-2` | 대상: Avocet 0.1.7, Windows x86-64

## 문제

### 현재 동작

`check`는 통과한다. 만들어진 값을 읽으면 JIT는 `0xC0000005` 또는 스택 넘침으로, 네이티브 실행 파일은 `STATUS_ACCESS_VIOLATION`으로 죽는다. `Err(value)`와 `Result<T?, E>`를 반환하는 함수도 같다.

### 기대 동작

`Ok(1)`을 `Ok(Some(1))`로 만든다. 변환하지 않는다면 `E4001`로 거부해야 한다.

### 재현

케이스: [`testset/defects/result_optional_payload.avo`](../../../testset/defects/result_optional_payload.avo)

```avocet
fn lookup(found: bool) -> Result<i64?, str> {
    if found {
        return Ok(7)
    }
    return Ok(none)
}

test "a plain value becomes an optional ok payload" {
    assert lookup(false) == Ok(none)
    assert lookup(true) == Ok(Some(7))
}
```

```text
avocet test --offline testset/defects/result_optional_payload.avo
```

```text
종료 코드 0xC0000005
```

케이스의 테스트 본문을 `main`으로 옮겨 네이티브로 실행한 결과다.

| 명령 | 결과 |
| --- | --- |
| `avocet check` | 통과 |
| `avocet run` (Debug) | STATUS_ACCESS_VIOLATION |
| `avocet run --release` | STATUS_ACCESS_VIOLATION |

### 우회 방법

다음 코드는 같은 컴파일러에서 통과한다.

```avocet
test "workaround" {
    let r: Result<i64?, str> = Ok(Some(7))
    assert r == Ok(Some(7))
}
```

## 영향과 원인

- 영향받는 타깃: 타입 검사를 거치는 모든 타깃. WASM은 확인하지 않았다.
- 원인 판단(가설): 타입 검사는 `Result<i64, _>`를 `Result<i64?, str>`에 대입할 수 있다고 보지만, 변환(`crates/avocet-hir/src/lower.rs`의 `coerce_optional`)은 가장 바깥 타입이 옵션일 때만 동작한다. payload의 `1`이 옵션 상자의 주소로 해석된다.
- 근거: 위 재현 결과. 소스에서 원인을 끝까지 추적하지는 않았다. 소스 경로는 Avocet 컴파일러 저장소 기준이다.
- 명세 근거: §2 Optional: `T?` 자리의 `T`는 `Some(value)`가 된다. §3은 메모리 안전한 값 의미론을 보장한다.

## 범위

### 포함

- 위 증상의 수정과 회귀 케이스 통과.

### 제외

- 이 문서에 적지 않은 새 문법이나 의미론의 추가.

## 관련 계약과 설계

- 명세: [압축 명세](../../spec/avocet-spec.md)
- 기존 회귀 케이스: [`testset/defects/result_optional_payload.avo`](../../../testset/defects/result_optional_payload.avo)

## 수정 계획

1. [x] 가설로 적은 원인을 디버거나 중간 표현 출력으로 확인하고 다른 백엔드의 영향을 조사한다.
2. [x] `Ok`·`Err`의 인자를 payload의 기대 타입으로 검사하고 감싼다. 이미 만들어진 `Result<T, E>` 변수처럼 감쌀 수 없는 경우는 `E4001`로 거부한다.
3. [x] JIT, Debug, LLVM Release, WASM의 결과가 같은지 확인한다.
4. [x] 관련 문서와 이 계획의 결과를 갱신한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 재현 사례 | `language_defect_cases_e2e`의 `result_optional_payload` | JIT, Debug, LLVM Release, WASM에서 기대 결과와 일치 | 통과 |
| 관련 회귀 | `avocet-hir`의 `defect_rules_tests`, `language_defect_cases_e2e`의 `edges::result_payload_wrapping` | 모두 통과 | 통과 |

## 결과

원인은 가설대로였다. 대입 가능 여부는 payload 안쪽까지 `T`를 `T?`에 허용했지만 변환은 가장 바깥에서만 했다. 직접 쓴 `Ok`, `Err`, `Some`은 인자를 payload의 기대 타입으로 바꾼다.

이미 만들어진 값은 안쪽을 바꿀 수 없으므로 `is_assignable_from`이 가장 바깥 단계에서만 감싸기를 허용한다. 그 밖의 안쪽 차이는 `E4001`이다. 같은 방식으로 메모리를 잘못 읽던 리스트, 튜플, 맵도 이제 거부한다. [`result_payload_wrapping.avo`](../../../crates/avocet-cli/tests/defect_edges/result_payload_wrapping.avo)가 네 백엔드에서, [`defect_rules_tests.rs`](../../../crates/avocet-hir/tests/defect_rules_tests.rs)가 거부하는 형태를 확인한다.
