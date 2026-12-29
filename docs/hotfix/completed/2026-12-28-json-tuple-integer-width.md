# Hotfix: 좁은 정수가 든 튜플의 JSON 변환이 할당 밖의 메모리를 읽음

상태: `completed` | 담당: `Claude` | 작성일: `2026-12-28` | 완료일: `2026-12-29`

심각도: `S1` | 진단 항목: `IMP-8` | 대상: Avocet 0.1.7, Windows x86-64

## 문제

### 현재 동작

`std.json.encode((level, on))`에서 `level`이 `u8`이면 `[7,true]` 대신 이웃한 메모리의 내용이 섞인 큰 수가 나온다. 값은 실행할 때마다 다르다. `(u8, u8)`로 복호화하면 메모리 검사가 배치 불일치를 보고하고 테스트 실행 전체가 끝난다. 8·16·32비트 정수가 모두 해당한다.

### 기대 동작

선언한 타입의 값을 그대로 변환한다.

### 재현

케이스: [`testset/defects/json_tuple_integer_width.avo`](../../../testset/defects/json_tuple_integer_width.avo)

```avocet
fn encode_level(level: u8, on: bool) -> str {
    return std.json.encode((level, on))
}

test "a tuple with a narrow integer encodes its value" {
    assert encode_level(7, true) == "[7,true]"
}

test "a tuple of narrow integers decodes" {
    let sum = match std.json.decode<(u8, u8)>("[1,2]") {
        Ok(pair) => pair.0 + pair.1
        Err(_) => 0
    }
    assert sum == 3
}
```

```text
avocet test --offline testset/defects/json_tuple_integer_width.avo
```

```text
error: Cranelift JIT failed: avocet-rt memory audit failed in test 'a tuple of narrow integers decodes': double_free=0, layout_mismatch=1, reclaimed_on_teardown=0
```

`run`은 케이스의 테스트 본문을 `main`으로 옮겨 실행한 결과다.

| 명령 | 결과 |
| --- | --- |
| `avocet check` | 통과 |
| `avocet test` (JIT) | 위치와 코드 없는 내부 오류 |
| `avocet run` (Debug) | 단언 실패 |
| `avocet run --release` | 단언 실패 |
| `avocet test`, 소스 `569390a` 빌드 | 위치와 코드 없는 내부 오류 |

이 결함으로 출력에 프로세스의 다른 메모리 내용이 섞일 수 있다. 외부로 보내는 JSON이라면 정보 노출이 된다.

### 우회 방법

다음 코드는 같은 컴파일러에서 통과한다.

```avocet
fn encode_level(level: u8, on: bool) -> str {
    return std.json.encode((i64(level), on))
}

test "workaround" {
    assert encode_level(7, true) == "[7,true]"
}
```

## 영향과 원인

- 영향받는 타깃: 위 표에서 확인한 네이티브 경로. WASM은 확인하지 않았다.
- 원인 판단(확인): `runtime/avocet-rt/src/json.rs`의 `field_layout`은 튜플 안의 좁은 정수가 8바이트로 넓혀져 있다고 가정한다. 컴파일된 코드는 원래 폭으로 저장하므로 런타임이 값의 뒤쪽과 할당 밖까지 읽는다. 레코드와 리스트는 원래 폭을 써서 정상이다.
- 근거: 위 재현 결과와 컴파일러 소스. 소스 경로는 Avocet 컴파일러 저장소의 커밋 `569390a` 기준이다.
- 명세 근거: §2 JSON: “The native codec supports … integers through `i64` and `u32`, … and tuples of those scalar, string, or list types”.

## 범위

### 포함

- 위 증상의 수정과 회귀 케이스 통과.

### 제외

- 이 문서에 적지 않은 새 문법이나 의미론의 추가.

## 관련 계약과 설계

- 명세: [압축 명세](../../spec/avocet-spec.md)
- 기존 회귀 케이스: [`testset/defects/json_tuple_integer_width.avo`](../../../testset/defects/json_tuple_integer_width.avo)

## 수정 계획

1. [x] 원인이 소스와 일치하는지 다시 확인하고 다른 백엔드의 영향을 조사한다.
2. [x] 튜플도 원래 폭의 배치를 쓰도록 런타임과 코드 생성을 맞춘다. 두 쪽이 같은 배치 함수를 쓰는지 LLVM 경로까지 확인한다.
3. [x] JIT, Debug, LLVM Release, WASM의 결과가 같은지 확인한다.
4. [x] 관련 문서와 이 계획의 결과를 갱신한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 재현 사례 | `language_defect_cases_e2e`의 `json_tuple_integer_width` | JIT, Debug, LLVM Release에서 기대 결과와 일치 | 통과 |
| 관련 회귀 | `language_defect_cases_e2e`의 `edges::json_tuple_widths`, `avocet-rt`의 JSON 단위 테스트, `stdlib_json_e2e` | 모두 통과 | 통과 |

## 결과

원인은 가설대로였다. 튜플의 좁은 정수를 원래 폭으로 저장하도록 코드 생성이 바뀐 뒤에도 런타임의 `field_layout`은 8바이트로 넓힌 배치를 가정했다. 이 예외를 없애고 레코드와 같은 배치 함수(`value_layout`)를 쓴다. 두 쪽이 다른 규칙을 가질 자리가 없어졌다.

[`json_tuple_widths.avo`](../../../crates/avocet-cli/tests/defect_edges/json_tuple_widths.avo)가 부호 있는·없는 모든 좁은 폭의 끝값, 문자열·64비트 정수와 섞인 튜플, 범위를 벗어난 입력의 오류를 네이티브 백엔드에서 확인한다. WASM은 `std.json`을 지원하지 않는다(기존 제한).
