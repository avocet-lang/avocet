# Hotfix: 네이티브 비동기 프레임의 가변 매개변수와 값 지원

상태: `complete` | 담당: `Claude` | 작성일: `2026-12-26`

## 문제

### 현재 동작

[`async_await.avo`](../../../examples/hotfix/solved/async_await.avo)는 비동기 메서드의 `mut self`, 맵 인자, `u64` 값과 `await`·`?`·`defer`를 함께 사용한다. 네이티브 `check`가 이 파일을 거부했다.

### 기대 동작

네이티브에서 검사하고 실행할 수 있다. 중단·재개, 오류 전파, 취소에서도 가변 인자의 갱신과 값의 소유권이 유지된다. 지원하지 않는 형태는 정확하게 진단한다.

### 재현

당시 예제는 `examples/hotfix/problem/`에 있었다.

```sh
avocet check examples/hotfix/problem/async_await.avo
```

`E4017` 8건을 보고했다. `insert`, `commit`, `begin`, `register_user`의 프레임 진단이 각 1건, `register_user`의 `await` 진단이 4건이다. 레코드 메서드가 `self`를 읽어 같은 타입의 레코드를 만드는 `async fn later(self, k: i64)`도 같은 진단으로 거부됐다.

## 영향과 원인

- 영향: `mut` 매개변수가 있거나 프레임에 `u64`, 부동소수점, 맵, 함수 값이 있는 네이티브 비동기 함수. JIT·Debug·LLVM Release 공통.
- 공통 검사 `native_async_frame_supported`가 이런 함수를 거부했다. 그 함수의 `await` 진단은 여기서 따라 나온 것이다. 막아 둔 실제 한계는 두 가지다.
  - Cranelift는 프레임의 모든 값을 정수 한 워드로 저장하고 복원했다.
  - LLVM의 `__poll` 함수는 래퍼가 받은 `mut` 인자의 주소를 알 수 없었다.
- 레코드 메서드는 소스에 없는 `u64` 때문에 거부됐다. 레코드 메모리를 재사용하는 [FBIP 단계](../../../crates/avocet-mir/src/fbip.rs)의 내부 임시 값이 `u64`다.
- 같은 이유로 따로 막혀 있던 제한도 있었다. 태스크 본문의 `f32`·`f64` 결과, 태스크의 부동소수점 캡처, 비동기 함수에서 변수로 나누는 `/`와 `%`다.

## 범위

### 포함

- 가변 매개변수와 모든 네이티브 값 타입의 프레임, 부동소수점 태스크 결과와 캡처, 비동기 함수의 나눗셈.
- Cranelift JIT·Debug와 LLVM Release의 상태 보존, 가변 접근, 오류·취소 정리.

### 제외

- WASM의 비동기 지원. 현황만 확인했다.
- 가변 캡처 클로저, 비동기 함수의 `ffi.addr_of`.

## 관련 계약과 설계

- 명세: [영문](../../spec/avocet-spec.md) · [한국어](../../spec/avocet-spec.ko.md) §6.1
- 설계: [LLVM 코루틴](../../design/codegen/llvm.md) · [Perceus](../../design/memory/perceus.md) · [스택 승격](../../design/memory/stack-promotion.md)
- 결정: [ADR-0026](../../adr/0026-strict-llvm-release-policy-and-async-lowering.md)

## 수정 계획

1. [x] 원본과 분리 사례로 거부 원인과 영향을 받는 CFG 값을 확인한다.
2. [x] 가변 인자의 수명, 배타성, 완료·오류·취소 시 규칙을 명세와 설계에 적는다. 호출한 쪽은 비동기 호출이 끝날 때까지 기다리므로 인자의 주소가 유효하고 동기 호출의 배타성 규칙이 그대로 적용된다.
3. [x] 두 백엔드의 하강을 고친 뒤 공통 검사를 없앤다.
   - Cranelift: 프레임 슬롯을 타입별 크기로 배치하고, `mut` 인자는 프레임에 복사했다가 완료나 취소 뒤에 되써 넣는다. 태스크 결과와 캡처를 타입에 맞게 읽는다.
   - LLVM: `mut` 인자의 주소를 프레임에 두고 `__poll`이 진입할 때 읽는다.
   - 공통: 비동기 함수의 매개변수는 항상 빌린다. 이미 취소된 태스크가 호출하면 본문이 시작되지 않아 소유한 인자를 해제할 곳이 없기 때문이다.
4. [x] 회귀 테스트를 추가하고 예제와 관련 문서를 갱신한다.

## 검증 및 완료 조건

모두 Windows x86-64에서 `AVOCET_TEST_REQUIRE_LLVM=1`로 실행했다.

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 재현 사례 | `avocet check examples/hotfix/solved/async_await.avo`, `async_await_example_runs` | `check` 성공, 세 경로의 상태와 반환값 확인 | 진단 0건, 통과 |
| 비동기 상태·정리 | `cargo nextest run -j 2 -p avocet-cli --test async_frame_values_e2e` | 가변 인자, 값 타입, `?`, `defer`, 중단 중 취소, 시간 초과, 시작 전 취소에서 JIT·Debug·Release 출력 일치, JIT 엄격 할당 감사 통과 | 6/6 통과 |
| 남은 제한의 진단 | 같은 바이너리의 `misuse_of_async_mut_arguments_and_wide_task_results_are_rejected` | `E2041`, `E2042`, `E4017` | 통과 |
| 관련 크레이트 | `cargo nextest run -p avocet-mir -p avocet-codegen-cranelift -p avocet-codegen-mlir` | 새 실패 0건 | 184개 통과, 2개 건너뜀 |
| 기존 회귀 | 비동기·LLVM·소유권·WASM CLI 바이너리 23개와 `cargo clippy --workspace --all-targets` | 새 실패 0건 | 289개 통과, 1개 건너뜀, clippy 통과 |
| WASM | `avocet check --target wasm32-wasip2` | 잘못된 코드 없이 진단 | 아래 결과 참고 |
| 문서 검사 | `.venv/Scripts/python.exe tools/check-docs.py` | 문제 0건 | 통과 |

ASAN과 TSAN은 실행하지 않았다.

## 위험과 복구

- 취소된 비동기 함수도 그때까지의 `mut` 갱신을 남긴다. 호출한 태스크의 `defer`가 그 값을 볼 수 있다.
- 비동기 함수의 매개변수를 소유로 바꾸지 않으므로, 인자를 그대로 저장하는 함수는 `dup`을 한 번 더 할 수 있다.

## 결과

비동기 함수는 동기 네이티브 함수와 같은 매개변수와 값 타입을 쓸 수 있다. 원본 예제와 레코드 메서드가 세 네이티브 경로에서 실행된다. 전체 워크스페이스 회귀는 모든 hotfix를 마친 뒤 한 번 실행한다. Linux·macOS는 검증하지 않았다.

남은 제한:

- 태스크 본문의 `Id<T>` 결과는 `E4017`이다. 런타임이 결과를 한 워드로 전달한다.
- `defer` 안의 `await`·`task.sleep_ms`와 비동기 함수의 `ffi.addr_of`는 이전처럼 `E4017`이다.
- WASM은 중단하지 않고 `await`도 없는 비동기 함수만 지원한다. `await`와 `task.sleep_ms`는 `E4017`이다. 원본 예제는 공개 메서드의 맵 매개변수를 컴포넌트 ABI로 내보낼 수 없어 `E4017`이다.

검증 중에 찾은 별도 결함은 [취소된 태스크의 `await` 없는 비동기 호출](../2026-12-26-cancelled-task-async-call.md)로 등록했다.
