# Hotfix: 비동기 함수의 스택 값을 중단 뒤에 읽음

상태: `complete` | 담당: `Claude` | 작성일: `2026-12-26`

## 문제

### 현재 동작

비동기 함수가 만든 레코드나 짧은 리스트 리터럴을 `task.sleep_ms` 뒤에 읽으면 쓰레기 값이 나오거나 잘못된 메모리 접근으로 끝났다. 진단은 없었다.

### 기대 동작

중단 전에 만든 값은 재개 뒤에도 그대로다.

### 재현

```avocet
struct P { x: i64, y: i64 }

async fn go(k: i64) -> i64 {
    let p = P { x: k, y: 7 }
    task.sleep_ms(1)
    return p.x * 10 + p.y
}

async fn main() {
    println("{await go(3)}")
}
```

기대값은 `37`이다. 수정 전 결과를 Windows x86-64에서 커밋 `89ae7c1`로 확인했다. 레코드 사례는 중단 전에 `println`을 한 번 더 넣고 실행했다.

| 사례 | `avocet run` | `avocet run --release` |
| --- | --- | --- |
| 위의 레코드 | `2687145780480` | `1407472694634285` |
| `let xs = [k, 2]`, 중단, `xs[1]` 읽기 | `8388611` | `-3689348814741910324` |
| 같은 리스트에 중단 뒤 `xs[1] = 4` | 접근 위반(`0xC0000005`) | 접근 위반(`0xC0000005`) |

중단이 없으면 정상이다. Linux·macOS는 확인하지 않았다.

## 영향과 원인

- 영향: 중단을 넘어 살아 있는 레코드·리스트 리터럴이 있는 네이티브 비동기 함수. JIT와 LLVM Release에서 재현했다. 안전한 코드에서 해제된 스택을 읽고 쓴다.
- 원인: [탈출 분석](../../../crates/avocet-mir/src/escape.rs)이 비동기 함수의 값도 스택에 두었다. 두 백엔드는 비동기 본문을 poll 함수로 만들고 중단할 때 변수만 프레임에 저장한다. 스택에 둔 값은 변수가 주소이므로, poll 함수가 반환한 뒤에는 사라진 스택을 가리킨다.

## 범위

### 포함

- 비동기 함수와 메서드, 태스크 본문의 스택 승격과 회귀 테스트.

### 제외

- [당시 프레임이 지원하지 않던 값과 가변 매개변수](2026-12-26-native-async-frame-support.md).

## 관련 계약과 설계

- 설계: [스택 승격](../../design/memory/stack-promotion.md), [LLVM 코루틴](../../design/codegen/llvm.md).

## 수정 계획

1. [x] 중단 지점과 스택에 둘 수 없는 값의 조건을 [스택 승격 설계](../../design/memory/stack-promotion.md)에 적는다. 중단 지점은 `task.sleep_ms`뿐이며, `await`는 하위 태스크를 끝까지 돌리므로 해당하지 않는다.
2. [x] 공통 탈출 분석에서 중단 직후에 살아 있는 값과 그 별칭·포함 관계의 값을 힙에 둔다. 백엔드는 고치지 않는다.
3. [x] 네이티브 세 경로의 실행 결과, 할당 감사와 승격 여부를 회귀 테스트로 고정한다.

중단을 넘지 않는 값은 스택에 남긴다. 반복문 슬롯 판정에 이미 있는 생존·별칭 분석을 그대로 쓰므로 새 분석이 필요하지 않다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 재현 사례 | 위 표의 세 사례를 `avocet run`과 `avocet run --release`로 실행 | 기대값 일치 | `37`, `2`, `4`로 일치 |
| 실행 결과와 소유권 | `cargo nextest run -p avocet-cli --test async_stack_values_e2e` | 레코드·리스트·중첩·반복문·태스크·메서드·시간 초과 취소의 JIT·Debug·Release 출력 일치, JIT 엄격 할당 감사 통과 | 2개 통과 |
| 승격 여부 | `cargo nextest run -p avocet-mir --test escape_analysis_tests` | 중단을 넘는 값은 힙, 넘지 않는 값은 스택 | 9개 통과 |
| 관련 크레이트 | `cargo nextest run -p avocet-mir -p avocet-codegen-cranelift -p avocet-codegen-mlir` | 새 실패 0건 | 184개 통과, 2개 건너뜀 |
| 기존 회귀 | 비동기·스택 승격·값 의미론·명세 동기화 CLI 바이너리 9개 | 새 실패 0건 | 53개 통과 |
| 문서 검사 | `.venv/Scripts/python.exe tools/check-docs.py` | 문제 0건 | 통과 |

## 위험과 복구

- 중단을 넘는 레코드와 리스트는 힙에 할당된다. 이전에는 할당이 없었지만 결과가 잘못됐다.
- 중단하는 연산을 새로 추가하면 탈출 분석의 `is_suspension_point`도 고쳐야 한다. 설계 문서에 적었다.

## 결과

중단 전에 만든 레코드와 리스트가 재개 뒤에도 값을 유지한다. [필드와 원소를 가변 인자로 전달](2026-12-26-mutable-place-arguments.md)을 검증하다 발견했으며, 그 수정과 무관하게 커밋 `89ae7c1`에도 있던 결함이다. Windows x86-64에서만 실행했으며 Linux·macOS는 검증하지 않았다. 전체 워크스페이스 회귀는 모든 hotfix를 마친 뒤 한 번 실행한다.

레코드를 만드는 일부 비동기 메서드가 `E4017`로 거부되던 문제는 [비동기 프레임 hotfix](2026-12-26-native-async-frame-support.md)에서 해결했다.
