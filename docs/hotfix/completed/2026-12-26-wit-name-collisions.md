# Hotfix: WIT 공개 이름 충돌

상태: `completed` | 담당: `미정` | 작성일: `2026-12-26`

## 문제

### 현재 동작과 근거

다음은 기존 백로그에서 옮긴 기록이다. 과거 결과와 제안이며 이번에 재현하거나 승인한 결과는 아니다. 묶인 원본 항목은 관련 이슈의 맥락을 보존하기 위해 그대로 둔다.

- **WIT에서 겹치는 공개 이름 (미해결):** 서로 다른 Avocet 이름이 [`to_wit_ident`](../../../crates/avocet-codegen-mlir/src/wit.rs)의 kebab-case 변환 뒤에 같아지면 `wasm32-wasip2` 빌드가 실패한다. `check`와 네이티브 실행은 통과한다. `0.1.6-w5`에서 발견했다. [`narrow_boundary.avo`](../../../tests/wasm/narrow_boundary.avo)의 `make_part`·`make_step`은 이 결함을 피하려고 고른 이름이며 결함을 고친 것이 아니다.
  - 재현 코드:

    ```avo
    pub struct Part { a: i64 }

    pub fn part(n: i64) -> Part { return Part { a: n } }

    pub fn main() { println(part(1).a) }
    ```

    `avocet run`은 `1`을 출력한다. `avocet build --target=wasm32-wasip2`는 다음 오류로 끝난다.

    ```text
    error: WebAssembly (wasm32-wasip2) lowering failed: WIT verify error: name `part` is defined more than once
         --> avocet.wit:9:5
    ```

  - 같은 원인으로 실패하는 조합(모두 재현함):

    | 충돌 | 예 | WIT 이름 | 실패 지점 |
    | --- | --- | --- | --- |
    | 타입과 함수 | `struct Part`, `fn part` | `part` | WIT 검증 |
    | 함수와 함수 | `fn get_part`, `fn getPart` | `get-part` | WIT 검증 |
    | 타입과 타입 | `struct PartA`, `struct Part_a` | `part-a` | WIT 검증 |
    | 타입과 생성된 payload 레코드 | `enum Step`의 `Turn { by: i64 }`, `struct StepTurnPayload` | `step-turn-payload` | WIT 검증 |
    | 레코드의 필드 | `ab_c`, `abC` | `ab-c` | 컴포넌트 타입 디코딩 |
    | enum의 분기 | `AbC`, `Ab_c` | `ab-c` | 컴포넌트 타입 디코딩 |

  - 문제: 오류가 Avocet 소스가 아니라 생성된 `avocet.wit`나 바이너리 오프셋을 가리키고, 오류 코드와 고치는 방법이 없다.
  - 진단 정책(승인, [WASM 설계](../../design/codegen/wasm.md)에서 확정):
    1. 이름을 자동으로 바꾸지 않고 거부한다. 접미사를 붙이면 선언을 추가하거나 순서를 바꿀 때 공개 인터페이스의 이름이 소리 없이 달라진다.
    2. WIT를 만들기 전에 인터페이스(타입·함수·생성된 레코드), 레코드, enum마다 변환된 이름의 중복을 검사한다. 내보내지 않는 선언은 검사하지 않는다.
    3. 전용 오류 코드로 두 선언의 소스 위치, 원래 이름, 겹친 WIT 이름을 알리고 한쪽의 이름 변경을 제안한다. 생성된 payload 레코드와 겹치면 그 레코드를 만든 enum 분기를 가리킨다. 충돌이 여럿이면 한 번에 모두 보고한다.
    4. 네이티브 타깃에서는 오류가 아니다. `check`에서는 `--target wasm32-wasip2`일 때만 보고한다.
  - 완료 기준: 표의 여섯 조합이 모두 정책대로 진단되고, 충돌이 없는 프로그램의 WIT 이름은 그대로이며, 두 경우를 회귀 테스트가 검사한다.

### 기대 동작

이 계획의 대상은 **WIT 공개 이름 충돌**이다. 승인한 정책으로 여섯 충돌 유형과 비충돌 이름의 타깃별 동작을 검증한다.

### 재현

위 기록의 재현 방법·테스트·보고서를 출발점으로 사용한다. 구체적인 입력, 환경 또는 명령이 없는 항목은 첫 조사 단계에서 작성하고 실제 결과를 기록한다.

## 영향과 원인

Windows에서 현재 소스로 `cargo build -p avocet-cli` 후 위 예제를 실행했다. `run`은 `1`을 출력했고 `check --target wasm32-wasip2`는 WIT 검증 오류를 다섯 개의 `E4017`로 분리해 첫 소스 위치에 표시했으며 `build --target=wasm32-wasip2`는 생성된 `avocet.wit` 위치를 표시했다. WIT 생성기가 변환 후 충돌을 검사하지 않고 검증기에 넘기며, 두 CLI 경로가 이 오류를 서로 다르게 처리한 것이 원인이다. 기존 명세는 WASM 컴포넌트 노출을 정하지만 이 중복 진단은 정하지 않았다.

실제 방출 범위에는 공개 메서드와 매개변수, enum payload 필드, 생성된 제네릭 특수화도 포함된다. 튜플 원소에는 이름이 없고 WIT에 노출하지 않는 제네릭 명명 타입은 대상이 아니다. 일반 가져온 타입은 방출하지 않으며 합성 `std.io.IoError`·`std.url.Url`은 방출될 수 있다. 워크스페이스 빌드는 선택된 진입 모듈의 WIT만 방출한다.

## 범위

### 포함

- WIT 공개 이름 충돌의 원인·필요성 및 기존 계약 조사와 위 완료 목표에 필요한 변경·검증.
- 관련 명세·설계, 회귀 테스트, 타깃 및 결과 기록의 갱신.

### 제외

- 위에 인용된 묶음 항목 중 이 계획의 대상이 아닌 다른 이슈의 구현.
- 이 계획에서 새로운 언어 의미론이나 내부 설계를 확정하는 것.

## 관련 계약과 설계

- 위 원본 기록의 링크와 [문서 관리 정책](../../documentation-policy.md), [백엔드 일치 기준](../../quality/backend-parity.md), [테스트 전략](../../quality/testing-strategy.md)을 출발점으로 한다.
- 변경 전 관련 영문·한국어 명세와 해당 설계·RFC·ADR을 확인한다. 계약 또는 설계가 불명확하면 결정을 먼저 기록한다. 성능 작업은 [성능 목표](../../quality/performance-targets.md)를 따른다.

## 수정 계획

1. [x] 현재 소스·환경에서 사례와 기존 테스트를 확인하고 재현 명령, 영향 범위와 미확인 원인을 기록한다.
2. [x] 관련 계약·설계와 대안을 검토하고 필요한 결정을 구현 전에 확정한다. 보류 중인 필요성·외부 환경 조건은 그대로 확인한다.
3. [x] 이 이슈에 필요한 변경과 독립적인 회귀 또는 측정 방법을 구현한다.
4. [x] 영향받는 타깃과 오류·경계·소유권을 검증하고 관련 문서와 실제 결과를 갱신한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 원본 사례 | `cargo nextest run -p avocet-cli --test check_target_e2e -p avocet-codegen-mlir --test wasm_wit_tests` | 여섯 충돌 유형과 비충돌 WIT 출력 검증 | 25개 통과. 행렬 테스트와 위치 테스트는 수정 전 기준 소스에서도 실패 확인 |
| 회귀와 타깃 | 위 nextest 명령 | WASM check/build AI-JSON, human, 다중 충돌, 비공개 선언, 네이티브 check/run/build | 통과. Windows x86-64에서 실행; 다른 OS 미검증 |
| 문서 검사 | `.venv\Scripts\python.exe tools/check-docs.py` | 문제 0건 | 통과 |
| 형식 검사 | `cargo fmt --check` | 문제 0건 | 통과 |

## 위험과 복구

- 계약·호환성·소유권 또는 기존 성능의 회귀 가능성을 조사한다. 성능 변경은 정확성과 기존 동작을 보존한다.
- 문제가 있으면 해당 변경을 되돌리고 기존 검증된 동작이나 진단을 유지한다. 확인되지 않은 우회책을 완료로 표시하지 않는다.

## 결과

`E4027`을 추가하고 WIT 생성 전에 변환된 이름의 충돌을 모두 수집한다. 소스 이름과 두 위치, 이름 변경 제안을 AI-JSON과 human 진단에 담는다. WASM check/build는 같은 검사를 사용하고 기존 비충돌 WIT 바이트를 유지한다. 공개되지 않은 워크스페이스 멤버는 WIT 없이 원본 MIR을 검사한다. 충돌 진단 행렬과 표준 라이브러리 위치 테스트는 기준 소스에서 실패하고 수정 후 통과했다. 워크스페이스 비방출 테스트는 중간 구현에서 실패한 뒤 통과했다. 비충돌 바이트 고정 테스트와 네이티브 테스트는 기존 동작의 보존을 검사한다. `cargo check -p avocet-cli --no-default-features`도 통과했으며 기존 `wasm_error_span` 미사용 경고가 나왔다. 전체 워크스페이스 회귀는 지시에 따라 실행하지 않았다. Windows 외 환경은 검사하지 않았다.
