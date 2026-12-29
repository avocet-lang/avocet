# Hotfix: LLVM의 동명 impl 메서드

상태: `completed` | 담당: `미정` | 작성일: `2026-12-26` | 완료일: `2026-12-28`

## 재현

`774960b`와 작업 시작 시점에 이미 스테이지된 계약식 변경이 있는 격리 worktree에서 Windows x86-64, clang 23.1.7, Wasmtime 51.0.2로 조사했다. `CARGO_BUILD_JOBS=6`과 `cargo build -p avocet-cli --offline`으로 현재 소스를 빌드했다.

- `A.get`과 `B.get`이 모두 수신자를 빌려 `i64`를 돌려주는 경우 JIT 단언이 통과했고 Debug, 엄격한 LLVM Release, WASM이 모두 `31`을 출력했다. Release는 `llvm-fns=4/4`였다.
- [완료된 제네릭 재현](2026-12-26-generic-method-symbols.md#재현)은 현 소스의 엄격한 Release(`llvm-fns=3/3`)와 Wasmtime에서 `31`을 출력했다. 제네릭 본문 이름에는 구체 수신 타입이 이미 들어 있다.
- 아래 혼합 사례는 JIT에서 `.step` 하강 실패(종료 `2`), Debug와 기본 Release 빌드에서 `E4017`(종료 `1`)을 재현했다. WASM은 빌드했지만 Wasmtime에서 `unreachable`로 트랩했다(종료 `3`).

```avocet
struct A { v: i64 }
impl A { fn step(self) -> i64 { return self.v } }
struct B { v: i64
    label: str }
impl B {
    fn step(self) -> B { return B { v: self.v + 1, label: self.label } }
}
fn value(n: i64) -> i64 {
    let a = A { v: 10 }
    let b = B { v: n, label: "value{n}" }
    let c = b.step()
    return a.step() + b.v + c.v + c.label.len
}
pub fn main() { println(value(5)) }
test "mixed modes" { assert value(5) == 27 }
```

재현 본문을 `modes.avo`로 저장하고 아래 명령을 사용했다. WASM은 생성된 컴포넌트를 실행한다.

```powershell
$env:AVOCET_STRICT_ALLOC_AUDIT = '1'
avocet test modes.avo
avocet build modes.avo -o modes-debug.exe
./modes-debug.exe
avocet build --release --verbose --emit-llvm-ir modes.ll modes.avo -o modes-release.exe
./modes-release.exe
avocet build --target=wasm32-wasip2 modes.avo -o modes.wasm
wasmtime run -C cache=n modes.component.wasm
```

## 원인과 변경

MIR 본문의 `A.step`과 `B.step`은 서로 다른 이름이지만 호출은 `.step`으로 기록한다. `A.step`은 `self`를 빌리고 `B.step`은 같은 타입의 레코드를 갱신해 돌려주므로 FBIP가 `self`를 소유 매개변수로 추론한다. Perceus의 `dup`·`drop` 삽입과 FBIP의 RC 상쇄는 `.step`에서 첫 선언의 매개변수 방식을 읽었다. 네이티브 백엔드는 그 방식과 일치하지 않는 메서드의 호출을 막았고, WASM은 소유 참조의 전달이 빠진 채 메서드를 호출했다.

- [Perceus](../../../crates/avocet-mir/src/perceus.rs)와 [FBIP](../../../crates/avocet-mir/src/fbip.rs)는 같은 타입 기반 조회를 사용한다. `.step`의 첫 인자에서 실제 수신 타입을 구해 해당 CFG 본문의 매개변수 방식을 읽는다. 이 규약은 [Perceus 설계](../../design/memory/perceus.md#algorithms)에 기록했다.
- [Cranelift](../../../crates/avocet-codegen-cranelift/src/cfg/mod.rs)와 [LLVM Release](../../../crates/avocet-codegen-mlir/src/native_release.rs)는 수신 타입으로 한정된 본문을 사용하므로 첫 선언을 기준으로 한 필터를 제거했다. 기존 [모듈 ABI](../../design/codegen/abi-lowering.md#모듈-심볼)로 링크한다. [LLVM 지원 범위](../../design/codegen/llvm.md#known-limitations)와 [CHANGELOG](../../../CHANGELOG.md)를 갱신했다.
- [영문 명세](../../spec/avocet-spec.md), [한국어 명세](../../spec/avocet-spec.ko.md), [백엔드 일치 기준](../../quality/backend-parity.md)이 정한 값·소유권·트랩 규약에 맞춘 구현 수정이다.

## 검증

| 확인 항목 | 실행 명령 또는 검사 | 실제 결과 |
| --- | --- | --- |
| 혼합 단일 파일 | 위 `avocet test` / `build`, 실행 파일 및 `wasmtime run` | JIT 엄격 할당 감사 1개 통과. Debug, LLVM Release, WASM 출력 `27`. 엄격한 Release `llvm-fns=4/4` |
| 모듈 경계 | `A`·`B`를 `values.avo`로 옮기고 `main.avo`에서 `use values`. 패키지에서 `avocet test`, `avocet build -o debug.exe`, `avocet build --release --verbose -o release.exe`, `avocet build --target=wasm32-wasip2 -o methods.wasm`, 각각 실행 | JIT 엄격 할당 감사 1개 통과. Debug, LLVM Release, WASM 출력 `27`. Release `llvm-modules=2/2`, `llvm-fns=4/4` |
| 새 회귀 | `AVOCET_TEST_REQUIRE_LLVM=1`, `AVOCET_REQUIRE_WASMTIME=1`로 `cargo test -p avocet-cli --offline --features map-counters --test memory_impl_method_ownership_e2e -- --nocapture` | 4개 통과, 총 7.08초. 양쪽 선언 순서에서 빌림·소유·`mut` 호출, 공유 필드와 단독 변수 재대입, `i64::MAX` 성공 경계, `E3020`·`E3021` 일치. 엄격한 Release `llvm-fns=9/9` |
| 정적 검사 | `cargo fmt --all --check`, `cargo clippy --offline -p avocet-mir -p avocet-codegen-cranelift -p avocet-codegen-mlir -p avocet-cli --all-targets -- -D warnings`, `python tools/check-docs.py` | 모두 통과. 문서 385개, 문제 0건 |
| 기존 회귀 | 기존 크레이트·통합 테스트, 전체 nextest, `tools/run-local-tests.py` | 관련 범위 통과. [회귀 검증](../../reports/release-validation/0.1.8-hotfix-regression.md) |

[새 테스트](../../../crates/avocet-cli/tests/memory_impl_method_ownership_e2e.rs)는 JIT에서 `AVOCET_STRICT_ALLOC_AUDIT=1`로 누수와 이중 해제 시도를 검사한다. Debug와 Release에서는 공유 레코드를 메서드에 넘긴 뒤 원본과 반환값을 모두 읽고, `map-counters` 런타임에서 할당·해제 수 일치 및 살아 있는 객체·바이트 0을 확인했다. 네이티브 실행 파일의 ASan·LSan과 Windows 이외 플랫폼은 미검증이다.

## 남은 제한

한 타입이 같은 이름의 메서드를 두 트레이트에서 구현하면(`impl One for A`와 `impl Two for A`의 `id`) 이 수정 전후 모두 네이티브 `check`가 `E4017`로, WASM이 빌드 오류로 거부한다. 두 본문의 이름이 `A.id`로 같기 때문이다. LLVM만의 제한이 아니므로 여기서 다루지 않았다.

LLVM과 WASM의 다른 미지원 연산·타입은 [LLVM 지원 범위](../../design/codegen/llvm.md#known-limitations)와 [타깃 지원표](../../reference/target-support.md)에 따른다.
