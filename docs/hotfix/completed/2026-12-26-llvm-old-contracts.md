# Hotfix: LLVM의 계약 old 하강

상태: `completed` | 작성일: `2026-12-26` | 완료일: `2026-12-28`

## 문제

현재 격리 worktree의 `774960b`와 기존 스테이지 변경을 빌드해 재현했다. 아래 스칼라 프로그램을 호출하면 JIT와 Debug는 `42`, `43`을 차례로 출력했다. 엄격한 LLVM Release는 두 함수의 `avocet.old` 연산을 하강할 수 없어 종료 코드 2를 반환했다.

```avocet
fn bump(n: mut i64) -> i64
    ensures result == old(n) + 1
{
    n += 1
    return n
}

async fn pause(n: mut i64) -> i64
    ensures result == old(n) + 1
{
    task.sleep_ms(1)
    n += 1
    return n
}

pub async fn main() {
    let mut n = 41
    println(bump(n))
    println(await pause(n))
}
```

별도 재현에서 `mut [i64]`의 첫 원소를 1에서 9로 바꾸고 `ensures old(xs) != xs`를 검사했다. JIT와 Debug가 사후 조건에서 종료 코드 101로 트랩했고, LLVM Release는 빌드에서 종료 코드 2로 거부했다. WASM `check`는 `E4017`과 종료 코드 1, WASM `build`는 `avocet.old` 미지원과 종료 코드 2를 반환했다.

## 원인과 수정

- CFG MIR의 `OldSnapshot`은 원문을 가진 표지였다. LLVM은 실행 하강이 없는 `avocet.old`를 생성했고, 사후 조건의 타입 기반 하강은 `old`를 읽지 못했다. 이제 각 발생 위치의 타입 있는 피연산자를 `requires` 뒤에 평가하고, 동기 임시 값 또는 비동기 poll 프레임에 저장한다. 사후 조건은 이 값을 읽고, 정상 반환과 `?` 전파는 검사 뒤 참조를 해제한다. 취소로 종료하는 poll은 소유한 스냅샷을 놓는다. [LLVM 하강](../../../crates/avocet-codegen-mlir/src/lower.rs)
- Cranelift 계약 래퍼는 이미 스칼라와 비동기 진입 스냅샷을 평가했다. 관리형 값은 포인터만 잡고 있어 본문에서 그 객체를 바꾸거나 해제할 수 있었다. 두 네이티브 경로가 스냅샷 참조를 보유하며, MIR 유일성 분석도 이 공유를 고려해 필요한 리스트 COW 검사를 남긴다. LLVM에 스냅샷 보유만 넣은 중간 구현에서도 리스트가 트랩했고, MIR에 `make_unique(xs)`가 돌아온 뒤 같은 재현이 `9`를 출력했다. [Cranelift 계약 래퍼](../../../crates/avocet-codegen-cranelift/src/support/contracts.rs) · [MIR 유일성 분석](../../../crates/avocet-mir/src/uniqueness.rs)
- 스냅샷 평가의 산술과 수치 변환은 기존 계약식의 단축 평가용 보호 조건과 부호성을 따른다. 생성된 문자열 임시 값을 놓고, Cranelift JIT는 트랩에서 래퍼 소유의 임시 값과 스냅샷도 놓는다. AOT 실행 파일도 사후 조건 위반을 `E3013`으로 보고한다. [선행 계약식 수정](2026-12-27-contract-condition-semantics.md) · [AOT 트랩 런타임](../../../runtime/avocet-rt/src/aot.rs)
- `?`의 조기 반환 경로는 CFG에 `ensures` 검사를 넣지 않았다. 그래서 `old`가 없는 사후 조건도 LLVM Release와 WASM에서 검사 없이 통과했고, JIT와 Debug는 `E3013`으로 멈췄다. 명세는 `ensures`를 함수 종료 시의 조건으로 정하므로 모든 `?` 반환에서 검사한다. [CFG 하강](../../../crates/avocet-mir/src/cfg_builder.rs)

## 범위와 남은 제한

- [영문 명세](../../spec/avocet-spec.md#5-contracts--inline-tests)와 [한국어 명세](../../spec/avocet-spec.ko.md#5-계약contract-및-인라인-테스트)의 기존 진입 값 규칙을 적용한다. 스칼라와 힙 스냅샷, 필드·길이, 수치 변환, 문자열 결합, 구조적 동등 비교를 기존 네이티브 계약식 범위에서 지원한다. 일반 함수·메서드 호출과 `E4030`은 Draft [RFC-0030](../../rfcs/0030-contract-clause-calls.md)의 범위다.
- WASM은 `old(...)`를 계속 거부한다. `check`는 `E4017`을, `build`는 하강 오류를 보고한다. [WASM 설계](../../design/codegen/wasm.md)
- AOT 트랩은 프로세스를 즉시 종료한다. 새 테스트의 할당 계측은 정상 종료에서 할당·해제 수와 살아 있는 객체·바이트를 비교한다. JIT 엄격 감사는 정상 종료에서 누수·이중 해제·레이아웃 불일치를 검사한다. AOT의 트랩 경로에서 누수 검사를 수행하거나 플랫폼별 ASan/LSan을 실행하지 않았다.

## 검증

Windows x86-64, Clang 23.1.7, Wasmtime 51.0.2에서 실행했다. 빌드는 `CARGO_BUILD_JOBS=6`, 새 테스트는 `AVOCET_TEST_REQUIRE_LLVM=1`과 `AVOCET_REQUIRE_WASMTIME=1`을 사용했다.

| 명령 또는 항목 | 실제 결과 |
| --- | --- |
| `cargo build --offline -p avocet-cli -p avocet-rt` | 성공. 수정 전후 바이너리로 재현을 실행했다. |
| `target/debug/avocet.exe run <재현.avo>`, `build <재현.avo> -o <exe>`, `build --release --verbose --emit-llvm-ir <ll> <재현.avo> -o <exe>` 및 실행 | `target/old-repro/scalar.avo`는 세 경로에서 `42`, `43`을, `heap.avo`는 `9`를 출력했다. 두 재현 모두 세 경로에서 종료 코드 0이고 엄격 LLVM Release는 각각 `3/3` 함수를 컴파일했다. |
| 같은 JIT·Debug·엄격 Release 명령으로 `target/old-repro/cancel.avo` 실행 | 문자열을 변경한 비동기 함수가 정지 중 타임아웃으로 취소됐다. 세 경로 모두 `defer`에서 `ab!`를, 호출부에서 `42`를 출력하고 종료 코드 0을 반환했다. LLVM은 `4/4` 함수를 컴파일했다. |
| `cargo build --offline -p avocet-cli -p avocet-rt --features avocet-cli/map-counters` | 성공. AOT 실행에 사용할 계측 런타임을 빌드했다. |
| `cargo test --offline -p avocet-cli --features map-counters --test language_contract_old_values_e2e` | 3개 통과, 0개 실패, 20.59초. 정규화 출력과 종료 코드, 선행 조건 `E3012`, 사후 조건 `E3013`, 0으로 나누기 `E3020`, 산술·변환 범위 오류 `E3021`이 일치했다. 스칼라·문자열·리스트·레코드, 여러 `old`와 반환, `?`, 비동기 재개·트랩을 비교했다. 정상 종료에서 JIT·Debug·Release의 살아 있는 객체와 바이트가 0이었고 할당·해제 수가 같았다. WASM 거부와 대조 프로그램의 Wasmtime 출력 `42`도 확인했다. |
| `cargo test --offline -p avocet-cli --features map-counters --test language_contract_conditions_e2e` | 4개 통과, 0개 실패. `old` 없는 `ensures`를 `?`로 위반하는 사례가 JIT, Debug, LLVM Release, WASM에서 모두 트랩한다. |
| 검토용 프로그램: `Option`, 튜플, 열거형, 맵, 중첩 리스트, 제네릭, `mut self` 메서드, 좁은 정수와 `f32`의 스냅샷 및 타임아웃 취소 | JIT, Debug, LLVM Release의 출력이 같고, Debug와 Release의 살아 있는 객체와 바이트는 0이었다. 회귀 테스트에는 넣지 않았다. |
| `cargo fmt --all --check` 및 `git diff --check` | 통과. |
| `cargo clippy --offline -p avocet-codegen-mlir -p avocet-codegen-cranelift -p avocet-mir -p avocet-rt -p avocet-cli --all-targets -- -D warnings` | 5개 변경 크레이트에서 경고·오류 0건. |
| `python tools/check-docs.py` | Markdown 385개, 문제 0건. |
| 기존 백엔드·CLI 회귀, 전체 workspace nextest, `tools/run-local-tests.py` | 관련 범위 통과. [회귀 검증](../../reports/release-validation/0.1.8-hotfix-regression.md). 기존 `old` 폴백 전제에 의존하던 CLI 테스트는 LLVM 지원과 명시적 폴백 선택에 맞게 갱신했다. |

새 테스트의 첫 실행에서는 WASM `check`의 진단 스트림을 잘못 선택했고, 좁은 정수의 `~`에 대한 HIR 정규화가 Cranelift의 기존 계약식 지원 범위를 벗어났다. 진단 스트림을 고치고 지원되는 단항 반전과 좁은 변환을 각각 검사해 재실행했다.

[새 회귀 테스트](../../../crates/avocet-cli/tests/language_contract_old_values_e2e.rs) · [백엔드 일치 기준](../../quality/backend-parity.md) · [LLVM 설계](../../design/codegen/llvm.md#계약의-진입-스냅샷)
