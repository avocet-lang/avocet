# Hotfix: 취소된 태스크가 await 없이 호출한 비동기 함수의 빈 결과

상태: `complete` | 담당: `Claude` | 작성일: `2026-12-26`

## 문제

### 현재 동작

수정 전에는 이미 취소된 태스크가 비동기 함수를 `await` 없이 호출하면 본문이 실행되지 않았다. 호출은 0이나 널 포인터를 정상 결과처럼 돌려주고 호출한 쪽은 계속 실행했다. 결과가 `Result`면 이를 읽는 `match`가 널을 역참조해 프로세스가 접근 위반으로 끝났다. 진단은 없었다.

### 기대 동작

비동기 함수를 `await` 없이 호출하는 프로그램은 컴파일되지 않는다. 안전한 코드는 만들어지지 않은 값을 읽지 않는다.

### 재현

```avocet
async fn res(v: i64) -> Result<i64, str> {
    return Ok(v)
}

async fn body(n: i64) -> i64 {
    return await task.scope(|s| async {
        let h = s.spawn(|| async {
            while not task.is_cancelled() {
                let spin = n
            }
            let r = match res(4) {
                Ok(v) => v
                Err(e) => -1
            }
            println("r {r}")
            return n
        })
        task.sleep_ms(20)
        s.cancel()
        return 1
    })
}

async fn main() {
    println("{await body(1)}")
}
```

수정 전에는 Windows x86-64에서 `avocet run`과 `avocet run --release`가 모두 `0xC0000005`로 끝났다. 수정하면서 같은 원인의 사례를 더 확인했다.

| 형태 | 수정 전 결과 |
| --- | --- |
| 취소된 태스크 안의 `task.scope(...)` | Debug는 길이가 0인 리스트, LLVM Release는 `0xC0000005` |
| 취소된 태스크 안의 `[4].map(f)`(`f`는 비동기 함수) | Debug에서 길이가 0인 리스트 |
| `s.spawn(\|\| f(x))`를 실행 도중 취소하고 `await h` | Debug와 LLVM Release 모두 `0xC0000005` |

## 영향과 원인

- 영향: 비동기 함수를 `await` 없이 호출하는 네이티브 코드. 자식 태스크를 `s.spawn(|| f(x))`로 시작하고 취소한 뒤 기다리는 흔한 형태도 해당했다. 취소 시점에 따라 나타나므로 간헐적이다.
- 원인: [`drive_poll`](../../../runtime/avocet-rt/src/task.rs)은 토큰이 취소됐으면 poll을 부르지 않거나 중단하고 미완료를 돌려준다. 두 백엔드의 래퍼는 그때 0을 반환한다. 이 값을 읽기 전에 태스크를 끝내는 취소 검사는 `await` 뒤에만 있다.
- `s.spawn(|| f(x))`의 태스크는 호출을 기다리지 않아서, `f`가 취소되어도 태스크가 정상 완료로 기록되었다.

## 결정

사용자가 비동기 함수를 `await` 없이 호출하는 것을 금지하기로 정했다. 구현하면서 다음 규칙을 함께 정했다.

- 금지 대상은 `async fn`, 표준 라이브러리의 비동기 함수, `task.scope`, `task.timeout`이다. 비동기 함수를 값으로 쓰는 것도 금지한다.
- 태스크 클로저의 본문 전체인 호출(`|| f(x)`)은 허용하고, 태스크가 그 호출을 기다린다. 명세의 예제와 기존 코드가 쓰는 형태다.
- `test` 블록에서 `await`를 허용한다. 그러지 않으면 비동기 함수를 테스트할 수 없다.

## 범위

### 포함

- 영문·한국어 명세, 공통 프런트엔드의 진단과 수정 제안, 태스크 본문의 하강, `test` 블록과 WASM의 `await`, 예제와 테스트의 이관.

### 제외

- [취소 테스트의 간헐 실패](../2026-12-26-async-cancellation-test-flakiness.md).
- `std.db`의 메서드. `async fn`으로 선언하지 않으며 런타임이 결과를 만든다.
- 취소된 태스크를 `await`한 부모의 결과. 트랩하며, 진단 방식은 [백로그](../../roadmap/backlog.md#검토-필요)에 적었다.

## 관련 계약과 설계

- 명세: 구조적 동시성([한국어](../../spec/avocet-spec.ko.md#61-구조적-동시성--defer), [영문](../../spec/avocet-spec.md#61-structured-concurrency--defer))
- 진단: [`E4029`](../../reference/diagnostics.md)
- 설계: [LLVM 코루틴](../../design/codegen/llvm.md), [WASM](../../design/codegen/wasm.md), [소유권](../../design/memory/perceus.md)

## 수정 계획

1. [x] 결정을 명세와 설계에 적는다.
2. [x] 공통 프런트엔드에서 진단하고, 태스크 본문의 호출을 기다리게 한다.
3. [x] 태스크 본문, 동기 함수, `defer`, `test` 블록의 호출을 검증한다.

## 검증 및 완료 조건

모두 Windows x86-64에서 실행했다.

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 재현 사례 | 위 소스를 `avocet run`, `avocet run --release`로 실행 | 컴파일 오류 | 모두 11행에서 `E4029`. `await`를 붙이면 `1`을 출력하고 정상 종료 |
| 진단과 수정 제안 | `cargo nextest run -p avocet-hir --test async_call_tests` | 거부·허용 사례, 제안을 적용한 소스의 재검사 | 5개 통과 |
| 명령과 백엔드 | `cargo nextest run -p avocet-cli --test async_call_await_e2e` | 8가지 명령·타깃에서 같은 `E4029`, 도중 취소에서 접근 위반 없음, `test` 블록과 WASM의 `await` | 5개 통과 |
| 관련 크레이트 | `cargo nextest run -p avocet-hir -p avocet-mir -p avocet-diag -p avocet-lsp -p avocet-mcp -p avocet-codegen-mlir -p avocet-codegen-cranelift -p avocet-parser -p avocet-rt --no-fail-fast` | 모두 통과 | 469개 통과, 13개 제외 |
| 관련 E2E | 비동기, 태스크, 네트워크, 프로세스, LLVM, WASM, 패키지, 예제 테스트 327개 | 새 실패 0건 | 첫 실행에서 309개 통과. 나머지 18개는 테스트 소스가 `await` 없이 호출한 것으로, 소스를 고친 뒤 모두 통과 |
| 저장소의 소스 | 추적하는 모든 `.avo` 파일에 `avocet check` | 의도한 오류 픽스처 외에 `E4018`·`E4029` 0건 | 0건 |
| 정적 검사 | 바뀐 크레이트의 `cargo clippy --all-targets -- -D warnings`, `cargo fmt --all --check`, `tools/check-docs.py` | 0건 | 0건 |

전체 회귀와 다른 플랫폼에서는 실행하지 않았다.

## 위험과 복구

- `await` 없이 호출하던 프로그램은 컴파일되지 않는다. 비동기 문맥에서는 컴파일러가 `await`를 넣는 수정을 제안한다. 동기 함수와 `main`은 직접 `async`로 바꿔야 한다. [변경 기록](../../../CHANGELOG.md)에 적었다.
- `defer` 본문은 중단할 수 없으므로 비동기 함수를 호출할 수 없다. `await`를 붙이면 네이티브에서 `E4017`이다.
- 트레이트 메서드와 구현의 `async`가 다르면 이제 `E4001`이다. 다르면 트레이트를 거친 호출이 검사를 피할 수 있다.

## 결과

- [`async_calls.rs`](../../../crates/avocet-hir/src/lower/async_calls.rs)가 호출이 가리키는 함수를 확인해 `E4029`를 보고한다. 태스크 클로저의 본문인 호출은 HIR에서 `await`로 감싼다.
- 표준 라이브러리의 비동기 함수 목록은 [`std_sys.rs`](../../../crates/avocet-hir/src/lower/std_sys.rs)에 있고, 단위 테스트가 `stdlib/std`의 선언 15개와 비교한다.
- WASM은 `await` 뒤의 취소 검사를 상수로 하강한다([`lower.rs`](../../../crates/avocet-codegen-mlir/src/lower.rs)). 수정 전에는 `await`를 쓴 비동기 함수를 컴파일하지 못했다.
- 회귀 테스트: [`async_call_tests.rs`](../../../crates/avocet-hir/tests/async_call_tests.rs), [`async_call_await_e2e.rs`](../../../crates/avocet-cli/tests/async_call_await_e2e.rs).
- [비동기 프레임 hotfix](2026-12-26-native-async-frame-support.md)를 검증하다 발견했으며 그 수정 전부터 있던 결함이다.
