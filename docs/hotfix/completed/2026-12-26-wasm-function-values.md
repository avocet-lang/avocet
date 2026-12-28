# Hotfix: WASM 함수 값

상태: `completed` | 작성일: `2026-12-26` | 완료일: `2026-12-28`

## 재현과 원인

Windows `x86_64-pc-windows-msvc`의 기준 커밋 `ea7ff65`에서 `CARGO_BUILD_JOBS=6 cargo build --offline -p avocet-cli`로 CLI를 빌드했다. 다른 모듈의 `const`와 리스트 `pop`·`insert`·`remove`·`clear`는 이 hotfix의 범위 밖이다.

```avocet
fn inc(x: i64) -> i64 { return x + 1 }
pub fn main() {
    let f: fn(i64) -> i64 = inc
    println(f(41))
}
```

- 위 입력을 `target/wasm-fn-repro.avo`에 두고 `target/debug/avocet.exe check target/wasm-fn-repro.avo --target wasm32-wasip2`와 `target/debug/avocet.exe build target/wasm-fn-repro.avo --target wasm32-wasip2 -o target/wasm-fn-repro.wasm`을 실행했다. 수정 전에는 두 명령이 생성 위치(3:29)와 호출 위치(4:13)에 각각 `E4017`을 냈다. 호스트 `run`은 `42`를 출력했다. 수정 후 두 WASM 명령이 성공했고 `wasmtime run -C cache=n target/wasm-fn-repro.component.wasm`도 `42`를 출력했다.
- `pub fn expose(f: fn(i64) -> i64) -> i64 { return 42 }`와 `pub fn main() {}`를 담은 `target/wasm-fn-wit-repro.avo`에서는 수정 전부터 두 WASM 명령이 공개 선언의 1:8에 같은 WIT `E4017`을 한 건 보고했다. 새 테스트에서 함수 값을 실제로 호출하는 공개 시그니처도 같은 진단 계약을 확인했다.
- 공통 MIR은 함수 참조·람다·간접 호출을 이미 표현했다. [타깃 진단](../../../crates/avocet-mir/src/codegen_support.rs)이 생성과 호출을 일괄 차단했고, [MLIR 하강](../../../crates/avocet-codegen-mlir/src/lower.rs)은 클로저 환경과 호출을 LLVM에서만 만들었다. WASM에는 함수 테이블, 간접 호출, 환경에 따른 해제 표현이 없었다. [다중 모듈 링크](../../../crates/avocet-codegen-mlir/src/wasm_link.rs)도 클로저 대상의 이름을 바꾸지 않았다.

## 설계와 실제 변경

- 구현 전에 [WASM 함수 값 설계](../../design/codegen/wasm.md#wasm-함수-값)를 정했다. 하나의 참조 카운트 객체가 테이블 슬롯과 캡처 설명자, 튜플 배치의 환경을 보관한다. 타입이 지정된 `call_indirect` 어댑터가 기존 WASM 인자 타입과 워드 수를 유지한다. 공통 워드 배열로 인자를 상자화하면 추가 변환과 저장이 필요하고, 네이티브의 실제 함수 주소는 WASM에서 사용할 수 없어 두 방식을 채택하지 않았다.
- [하강](../../../crates/avocet-codegen-mlir/src/lower.rs), [코어 인코더](../../../crates/avocet-codegen-mlir/src/wasm_emit.rs), [모듈 링크](../../../crates/avocet-codegen-mlir/src/wasm_link.rs)에 생성·호출·이름 해석을 연결했다. 생성 시 관리 캡처를 retain하고, 간접 호출은 인자와 환경을 빌린다. 대상이 관리 인자를 소유할 때 어댑터가 참조를 추가한다. [WASM 해제 설명자](../../../crates/avocet-codegen-mlir/src/wasm_runtime.rs)와 [런타임 작업 목록](../../../crates/avocet-codegen-mlir/src/wasm_runtime.wat)이 마지막 클로저 참조에서 캡처를 해제한다. 구현 도중 빈 환경에서 해제 설명자의 필드 개수를 잘못 읽어 힙 검사 빌드가 트랩했다. 빈 설명자의 kind를 확인하고 필드 순회를 종료하도록 고쳤다.
- [MIR 진단](../../../crates/avocet-mir/src/codegen_support.rs)은 지원하는 함수 값을 통과시키고 호출 ABI 미지원 시 생성·호출 위치를 표시한다. [CLI](../../../crates/avocet-cli/src/main.rs)는 클로저 하강 오류도 `check`와 같은 `E4017` 경로로 보고한다. 공개 WIT 진단과 캡처 금지는 기존 규칙을 따른다.
- [새 종단 간 테스트](../../../crates/avocet-cli/tests/wasm_function_values_e2e.rs)는 이름 있는 함수, 캡처 유무, 문자열과 리스트의 소유권, 함수 값의 인자·반환·지역 변수·필드·리스트·맵·풀·옵션 저장, 튜플 variant 생성자, 제네릭, 모듈 간 함수와 그 모듈의 비공개 클로저 대상, `i8`·`i16`·`u8`·`u64`·`f32`, `Id<T>`와 `Id<T>?`, `()` 반환, 클로저 내부 트랩을 검사한다. 함수 값 미지원에 의존하던 [타깃 진단](../../../crates/avocet-cli/tests/cli_check_target_e2e.rs), [Week 87](../../../crates/avocet-cli/tests/language_function_values_e2e.rs), [Week 88](../../../crates/avocet-cli/tests/language_function_value_storage_e2e.rs), [Map 행렬](../../../crates/avocet-cli/tests/collections_map_matrix_e2e.rs)도 갱신했다.
- [함수 값 설계](../../design/codegen/function-values.md), [Map 설계](../../design/memory/generic-map-value-storage.md), [타깃 지원표](../../reference/target-support.md), 영문·한국어 명세의 백엔드 제한 및 [CHANGELOG](../../../CHANGELOG.md)를 갱신했다. 언어 의미론은 기존 명세를 따른다.

## 실행 결과

Windows에서 Wasmtime 51.0.2와 clang 23.1.7을 사용했다. `CARGO_BUILD_JOBS=6`, `AVOCET_TEST_REQUIRE_LLVM=1`, `AVOCET_REQUIRE_WASMTIME=1`을 적용했고 새 테스트의 임시 디렉터리는 worktree의 `target/` 아래로 지정했다.

| 명령 | 결과 |
| --- | --- |
| `cargo test --offline -p avocet-cli --test wasm_function_values_e2e -- --nocapture` | 새 테스트 5개 통과. JIT 엄격 할당 감사, Debug, LLVM Release 및 WASM 모두 동일 출력 `3584`와 클로저 트랩 `E3020` 확인. 가변 캡처 `E4017`은 JIT·Debug·엄격 Release·WASM에서 비교했고, 공개 WIT와 미지원 호출 ABI는 WASM `check`·`build`의 AI-JSON 진단과 위치를 비교했다. |
| `target/debug/avocet.exe build --release -o target/wasm-fn-final-native-repro/main.exe target/wasm-fn-final-native-repro/main.avo` | 폴백 플래그 없이 LLVM `-O3`, `llvm-modules=2/2`, `llvm-fns=29/29`. 실행은 `3584` 출력, 종료 0. |
| `avocet check --target=wasm32-wasip2 target/wasm-fn-final-repro/main.avo`, `avocet build --target=wasm32-wasip2 -o target/wasm-fn-final-repro/main.wasm target/wasm-fn-final-repro/main.avo` (`AVOCET_WASM_HEAP_STATS=1`) | 검사와 빌드 성공. 새 테스트의 입력을 별도 재현 파일로 사용했다. |
| `wasmtime run -C cache=n target/wasm-fn-final-repro/main.wasm` 및 `.component.wasm` | 둘 다 `3584`, 종료 0. 코어 게스트 힙은 할당 2,348회, 해제 2,348회, 재사용 387회, 잔존 0바이트. 컴포넌트의 통계에는 WASI 어댑터 버퍼도 포함되므로 게스트의 누수 검증에는 코어 통계를 썼다. |
| `cargo fmt --all --check` | 통과. |
| `cargo clippy --offline -p avocet-cli -p avocet-codegen-mlir -p avocet-mir --all-targets -- -D warnings` | 통과(경고 0건). |
| `python tools/check-docs.py` | 문제 0건. |
| 내용을 고친 기존 테스트만 실행: `cli_check_target_e2e span_level`, `language_function_values_e2e`, `language_function_value_storage_e2e wasi_`, `collections_map_matrix_e2e wasm` | 각각 1개, 5개, 1개, 1개 통과. |
| 검토용 비교 프로그램(JIT·Debug·엄격 Release·WASM) | 함수 밖으로 나가는 레코드·리스트·튜플·enum·옵션·Result·맵·모든 폭의 스칼라 캡처, 중첩 클로저, 비동기 함수 인자, 제네릭 고차 함수, 캡처한 리스트의 `E3023`이 일치. 두 프로그램의 WASM 힙은 할당과 해제 횟수가 같고 잔존 0바이트. |

확장 테스트의 첫 실행에서 `Pool.new<fn(...)>()`가 공통 파서에서 `E1023`을 냈다. 선언 타입 `Pool<fn(...)>`에서 인자를 추론하는 기존 문법으로 픽스처를 고쳐 네 백엔드에서 풀 저장·호출을 확인했다.

## 남은 제한과 미실행 검증

- 공개 WIT 시그니처에 등장하는 함수 값은 `E4017`이다. 가변·스코프 제한 캡처, 비동기 함수 자체를 함수 값으로 만드는 형태와 지원 범위 밖의 호출 ABI는 기존 제한을 따른다. WASM Release용 LLVM 경로는 [별도 설계](../../design/codegen/wasm.md#wasm-llvm-release-연결-계획)이며 이 검증은 자체 WASM 인코더를 사용했다.
- 네이티브 백엔드는 클로저가 클로저를 캡처한 긴 사슬을 해제할 때 스택이 넘친다. 이 수정 이전부터 있던 결함이며 [별도 hotfix](../2026-12-27-closure-chain-release-recursion.md)로 다룬다. WASM은 작업 목록으로 해제하므로 20만 단계도 정상 종료한다.
- 위에 적은 것 외의 기존 회귀 테스트, 전체 workspace nextest, `tools/run-local-tests.py`는 미실행이다. Linux·macOS, 새니타이저, 전체 저장 타입 행렬과 성능 검증도 미실행이다.

이후 관련 범위의 회귀를 통과했다. [회귀 검증](../../reports/release-validation/0.1.8-hotfix-regression.md)
