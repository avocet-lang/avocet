# Hotfix: 읽기 전용 인라인 호출의 참조 계수

상태: `completed` | 담당: `미정` | 작성일: `2026-12-26` | 완료일: `2026-12-28`

## 재현과 원인

2026-12-27 Windows, `ea7ff65e1eed1341e3348812f909aa4db8574696` 및 작업 시작 때 스테이지에 있던 변경을 포함한 기준선에서 다음을 확인했다.

- `cargo build --locked --offline -p avocet-cli --bin avocet -p avocet-rt`로 현재 소스를 빌드했다. 수정 전에 만든 `target/debug/avocet.exe`를 `target/inline-rc/avocet-before.exe`로 복사했다. 두 버전은 같은 `AVOCET_RT_DIR=target/debug`의 런타임을 사용했다.
- `avocet check --dump-mir repro.avo`에서 `count(a)` 뒤에도 `a.len`을 읽으면 기준선은 `dup(a)`, `__inl_xs = a`, `drop(__inl_xs)`를 남겼다. 아래의 두 호출은 수정 전후 모두 출력이 `3\n3\n3\n1\n`이다. 수정 후 첫째 호출의 쌍은 사라지고, 둘째 호출의 `dup(b)`와 인라인 바인딩의 `drop`은 남는다.

```avocet
@inline
fn count(xs: [i64]) -> i64 { return xs.len }
@inline
fn pair(xs: [i64], n: i64) -> i64 { return xs.len + n }
fn replace(xs: mut [i64]) -> i64 {
    xs = [9]
    return 1
}
fn main() {
    let a = [1, 2, 3]
    let mut b = [1, 2]
    println(count(a))
    println(a.len)
    println(pair(b, replace(b)))
    println(b.len)
}
```

일반 호출의 매개변수는 기본적으로 빌린다. 인라이너는 호출을 펼칠 때 같은 인자를 소유 지역 변수 대입으로 하강했다. Perceus는 그 대입에 소유 참조를 넘기면서 살아 있는 원본에 `dup`을 넣고 인라인 바인딩의 마지막 사용 뒤 `drop`을 넣었다. FBIP 상쇄는 서로 다른 장소에 있는 이 명령을 호출 단위의 짝으로 다루지 않는다.

짧은 비탈출 리스트는 수정 전부터 스택 승격으로 루프 안의 쌍이 제거됐다. 새 값이 든 임시 변수나 네이티브 Map 인덱스의 소유 조회 결과를 매개변수로 옮기는 경우에도 추가 인자 참조는 필요하지 않았다. Map 자체를 넘겨 읽을 때 생기는 인라인 바인딩의 쌍과 Map 조회 연산 자체의 소유권은 별개다.

## 변경

- [인라이너](../../../crates/avocet-mir/src/inline.rs)와 [CFG 생성기](../../../crates/avocet-mir/src/cfg_builder.rs)는 기존 지역 변수와 인자 평가 위치를 유지하고 힙 인자 바인딩에 후보 표시를 전달한다. 리스트 원소는 기존 검사와 인덱스 평가 순서대로 인라인 바인딩에 바로 읽는다.
- [Perceus](../../../crates/avocet-mir/src/perceus.rs)는 원본 루트의 변경·범위 종료, 매개변수의 변경·소유권 전달, 중단 지점을 검사한다. 빌림이 확정되면 원본을 그 경로의 마지막 빌림 읽기까지 살려 둔다. 원본이 바뀌거나 소유권이 필요한 경우에는 기존 소유 바인딩을 사용한다.
- [FBIP](../../../crates/avocet-mir/src/fbip.rs)는 레코드 저장소를 재사용할 때 빌림을 통한 읽기도 검사한다. 이 검사 없이 인자 빌림만 적용했을 때 `score(node)`가 새 레코드를 만든 뒤 `node.number * 10 + next.number`를 읽는 재현에서 `12`가 `22`로 바뀌었다. MIR에서 `drop_reuse(first)`가 빌림의 마지막 읽기보다 먼저 실행됐으며, 새 회귀는 이 재사용을 막고 `12`를 확인한다.
- [스택 승격](../../../crates/avocet-mir/src/escape.rs)은 CFG 안에서 빌린 인자의 원본을 기존 복사·투영 관계로 추적한다. 이 경로를 분리하기 전에는 짧은 리스트가 새 빌림 표시 때문에 힙으로 내려가는 것을 확인했다. 이제 짧은 리스트의 스택 초기화를 새 MIR 검사에서 확인한다.
- [Perceus 설계](../../design/memory/perceus.md#인라인-호출의-인자), [최적화 파이프라인](../../design/mir/optimization-pipeline.md), [스택 승격 설계](../../design/memory/stack-promotion.md), [FBIP 설계](../../design/memory/fbip.md)와 [CHANGELOG](../../../CHANGELOG.md)를 갱신했다.

기존 지역 변수와 빌림 규약을 사용해 MIR 연산, 이름 규칙, 내부 호출 ABI와 공개 언어 계약을 유지했다. 인자 표현식을 본문에 대입하는 방식은 원소 검사 순서나 읽기 횟수를 바꿀 수 있어 제외했다. FBIP의 기본 블록 내 상쇄를 확장하는 방식도 분기·조기 종료 경로의 원본 생존을 직접 표현하기 어려워 제외했다.

## 검증

Windows x86-64에서 `CARGO_BUILD_JOBS=6`, `AVOCET_TEST_REQUIRE_LLVM=1`, `AVOCET_REQUIRE_WASMTIME=1`, `AVOCET_STRICT_ALLOC_AUDIT=1`을 설정했다. Native 런타임과 테스트 임시 파일은 worktree의 `target` 아래에 두었다.

| 명령 | 실제 결과 |
| --- | --- |
| `cargo test --locked --offline -p avocet-cli --test memory_inline_borrowed_rc_e2e -- --nocapture` | 새 테스트 4개 통과, 총 18.81초. [픽스처](../../../tests/llvm_values/inline_borrowed_rc.avo)의 출력은 JIT·Debug·엄격 LLVM Release·WASM에서 `7\n8\n631\n`이었다. LLVM은 함수 24/24를 컴파일했다. JIT 엄격 할당 감사를 통과했고, WASM 힙은 할당·해제 각 61회와 잔여량 0바이트를 기록했다. |
| 위 테스트의 MIR 검사 | 문자열·리스트·맵·레코드, 필드·원소, 같은 루트의 두 인자, 중첩 인라인, 반복문, `?`, `defer`에서 제거를 확인했다. 재대입, 원소·필드 갱신, 내장 리스트 변경과 `mut` 별칭 경로는 스냅샷을 보존했다. 인자 인덱스 변수만 뒤에서 바뀌는 경우에는 원소를 한 번 읽고 빌렸다. 반환에 넘기는 인자는 소유 참조를 받아 이동했다. |
| 위 테스트의 트랩 검사 | 범위 밖 인자가 뒤쪽 인자의 출력보다 먼저 `E3023`으로 트랩했다. 네 타깃의 표준 출력은 `start\n`이다. 별도 재현의 프로세스 종료 코드는 네이티브 101, Wasmtime 51.0.2의 실행기 종료 코드 3이었다. |
| 위 테스트의 비동기 검사 | 즉시 완료하는 `await`의 값과 정상 해제를 네 실행 경로에서 비교했다. 실제로 중단하는 `task.sleep_ms(1)`의 앞에서 만든 바인딩은 소유 참조를 보존했고, JIT 감사·Debug·엄격 LLVM Release를 통과했다. WASM의 `check`는 기존 미지원 진단 `E4017`을 냈다. |
| 검토 중 임시 프로그램 대조 | 인라인 호출의 뒤쪽 인자가 앞쪽 인자의 원본을 바꾸는 프로그램을 무작위로 280개 만들어 수정 전후 컴파일러의 JIT 출력과 엄격 할당 감사 결과가 모두 같음을 확인했다. 별도의 20개는 수정 전 JIT 출력과 수정 후 JIT·엄격 LLVM Release·WASM 출력이 같았다. 생성기는 저장소에 넣지 않았다. |
| `cargo fmt --all --check` | 통과 |
| `cargo clippy --locked --offline -p avocet-hir -p avocet-mir -p avocet-codegen-cranelift -p avocet-cli --all-targets -- -D warnings` | 통과 |
| `python tools/check-docs.py` | Markdown 386개, 문제 0건 |
| 기존 테스트 스위트, 전체 워크스페이스 nextest, `tools/run-local-tests.py` | 관련 범위 통과. [회귀 검증](../../reports/release-validation/0.1.8-hotfix-regression.md) |

### 수정 전후 측정

Windows NT 10.0.26300, Intel Core i7-9700KF 환경에서 힙 리스트 `[1, 2, …, 65]`의 `@inline count(xs)`를 1,200만 회 호출해 합을 출력했다. 기준선과 수정본의 `avocet build heap-bench.avo -o <exe>` 및 `avocet build --release heap-bench.avo -o <exe>`로 각각 빌드했다. 양쪽 Release는 Clang 23.1.7이 모듈 1/1과 함수 2/2를 컴파일했다. 기준선 MIR의 루프에는 `dup(xs)`와 `drop(__inl_xs_3)`가 있었고, 수정본에는 루프 출구의 `drop(xs)`만 남았다.

프로필마다 두 실행 파일을 한 번씩 예열한 뒤, 각 쌍의 실행 순서를 바꾸며 11회씩 측정했다. `python target/inline-rc/measure.py > target/inline-rc/measure.json`으로 Python `time.perf_counter()`가 프로세스 시작부터 종료까지 잰 원시 표본을 저장했다. 출력의 줄바꿈을 LF로 맞춘 뒤 모든 실행의 `780000000\n`과 SHA-256 `4ed89ec7f3fa4921e87f4ec677a4fcbacbebeda880e55bbfaf6d189d0bb0c0a9`를 확인했다.

| 실행 경로 | 수정 전 중앙값 / 표준편차 / 범위 (ms) | 수정 후 중앙값 / 표준편차 / 범위 (ms) |
| --- | --- | --- |
| Debug | 511.20 / 3.46 / 508.32–518.23 | 75.37 / 1.92 / 75.01–81.40 |
| 엄격 LLVM Release | 424.00 / 4.36 / 421.28–436.68 | 13.19 / 0.52 / 12.55–14.08 |

이 수치는 참조 계수 호출이 반복되는 한 입력의 결과다. LLVM이 참조 계수 호출이 사라진 루프를 더 최적화한 효과와 프로세스 시작 비용도 포함한다.

## 남은 제한

- 기존 인라이너가 후보에서 제외하는 가변 매개변수, `async fn` 자체, 클로저 본문과 일반 조기 반환·`?`·`defer`가 있는 피호출 함수는 기존 호출 경로를 따른다. 해당 구문이 있는 **호출자**의 지원 경로는 새 테스트로 확인했다. 원본 루트를 여러 정리 경로에서 동일하게 증명하지 못하면 소유권을 유지한다.
- Map 조회 자체가 돌려주는 소유 참조, 인자 평가 중 스냅샷, 스레드·FFI·중단 경계를 지나는 참조와 실제 소유권 전달은 별도 비용이나 기존 안전 조건이 있다.
- WASM의 실제 `task.sleep_ms` 실행은 대상 미지원으로 검사하지 못했다. 네이티브 AOT는 실행·출력·트랩을 비교했고 할당·이중 해제 계측은 JIT와 WASM에서 실행했다. 트랩 뒤 종료 처리에 대한 JIT 감사의 회수량 검사는 정상 종료와 같은 방식으로 적용되지 않는다.
