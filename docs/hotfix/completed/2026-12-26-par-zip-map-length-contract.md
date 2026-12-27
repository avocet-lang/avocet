# Hotfix: std.par.zip_map의 길이 계약을 검사하지 않음

상태: `complete` | 담당: `Claude` | 작성일: `2026-12-26`

## 문제

### 현재 동작

[`std.par.zip_map`](../../../stdlib/std/par.avo)은 `requires a.len == b.len`을 선언한다. 수정 전에는 길이가 다른 리스트를 넘기면 트랩 없이 짧은 쪽에 맞춰 자른 결과를 반환했다.

### 기대 동작

사용자 함수의 `requires`와 같이 `E3012`로 멈춘다.

### 재현

```avocet
use std.par

fn count(n: i64) -> i64 {
    return n
}

pub fn main() {
    let xs: [f64] = [1.0, 2.0]
    println(par.zip_map(xs, xs.slice(0, count(1)), |x, y| x + y).len)
}
```

수정 전에는 Windows x86-64의 `avocet run`이 `1`을 출력하고 정상 종료했다. Debug와 대체 Release도 같았다. 같은 `requires`를 쓴 사용자 함수는 JIT에서 `E3012`로 멈췄고, 네이티브 실행 파일에서는 코드 없이 `contract or assertion failed`로 멈췄다.

## 영향과 원인

- 영향: 길이가 어긋난 입력을 알아채지 못하고 잘린 결과로 계속 계산한다. 잘린 범위만 읽으므로 범위 밖 읽기는 관찰되지 않았다.
- 원인: 컴파일러가 [`zip_map`을 내장 호출로 낮추면서](../../../crates/avocet-hir/src/lower.rs) `.avo` 선언의 계약을 쓰지 않았다. [런타임 커널](../../../runtime/avocet-rt/src/simd.rs)은 두 길이의 최솟값을 사용한다.
- MLIR 경로는 계약이 없는 `zip_map`의 반복문 안에 경계 검사를 두었지만([`contract_opt_and_scf_tests.rs`](../../../crates/avocet-codegen-mlir/tests/contract_opt_and_scf_tests.rs)), 첫 리스트가 짧으면 검사에 걸리지 않았다.

## 범위

### 포함

- 지원하는 백엔드에서 `zip_map` 호출의 길이 검사, 합친 내적과 GPU 전환 경로, 회귀 테스트.

### 제외

- 호출할 수 없는 `scale_add`, `dot_f32` 등의 연결. [기술 부채](../../roadmap/technical-debt.md)에 있다.

## 관련 계약과 설계

- 명세: [계약 프로그래밍](../../spec/avocet-spec.ko.md)의 `requires`
- 진단: [`E3012`](../../reference/diagnostics.md)
- 관련 제안: [RFC-0026](../../rfcs/0026-avocet-stdlib-and-builtin-bindings.md)

## 수정 계획

1. [x] 백엔드와 최적화 경로마다 현재 결과를 확인한다.
2. [x] 공통 단계에서 길이 검사를 넣고, 길이가 같음을 증명한 호출에서만 생략한다.
3. [x] 길이가 다른 두 방향과 빈 리스트의 회귀 테스트를 추가하고 [증거 목록](../../../tests/stdlib-api-coverage.json)에 적는다.

## 검증 및 완료 조건

모두 Windows x86-64에서 실행했다.

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 재현 사례 | 위 프로그램을 `avocet run`, `run --release --allow-cranelift-fallback`, `run --fat`으로 실행 | `E3012` | 세 경로 모두 `E3012: contract precondition failed`, 종료 코드 101 |
| 길이 불일치 | `cargo nextest run -p avocet-cli --test zip_map_lengths_e2e` | JIT, Debug, 대체 Release, GPU 전환 빌드에서 `E3012` | 6개 통과. 경로마다 호출 19가지 |
| 정상 길이와 메모리 | 위 테스트가 `AVOCET_STRICT_ALLOC_AUDIT=1 avocet test`와 네이티브 두 경로를 실행 | 올바른 값, 누수와 이중 해제 0건 | 통과, 0건 |
| MLIR | `contract_opt_and_scf_tests`, `linalg_vector_simd_tests` | 검사를 방출하고 기존 융합과 경계 검사 제거를 유지 | 통과 |
| API 증거 | `cargo nextest run -p avocet-cli --test stdlib_api_coverage_e2e` | 통과 | 3개 통과. 트랩 계약 7/12 → 8/12, 실패 계약 51/105 → 52/105 |
| 바뀐 크레이트 | `cargo nextest run -p avocet-mir -p avocet-diag -p avocet-hir -p avocet-codegen-cranelift -p avocet-codegen-mlir -p avocet-rt -p avocet-mcp` | 모두 통과 | 410개 통과, 13개 제외 |
| 관련 E2E | 길이 계약, 내적, SIMD, GPU, 계약, LLVM, WASM, 비동기 테스트 | 모두 통과 | 294개 통과, 2개 제외 |
| 성능 | 검사를 끈 컴파일러와 켠 컴파일러를 같은 Release 프로필로 빌드해 번갈아 40회씩 실행 | `tests/benchmarks/simd` 회귀 없음 | 중앙값 `dot_reduce` 294.6ms → 291.5ms(−1.1%), `scale_add` 101.6ms → 101.3ms(−0.3%) |
| 정적 검사 | 바뀐 크레이트의 `cargo clippy --all-targets -- -D warnings`, `cargo fmt --all --check` | 경고 0건 | 0건 |

전체 회귀와 다른 플랫폼에서는 실행하지 않았다. WASM은 `std.par`의 함수 값을 지원하지 않아 컴파일을 거부하므로 해당하지 않는다. GPU 전환 빌드에서는 GPU 디스패치 기록이 나오기 전에 멈추는 것을 확인했다.

## 위험과 복구

- 자르는 동작에 기대던 코드는 멈춘다. [변경 기록](../../../CHANGELOG.md)에 적었다.
- 검사가 남는 호출은 호출마다 약 1.8ns가 더 든다. 원소 4개의 내적을 3천만 번 반복하면 262.5ms에서 316.5ms로 21% 느려진다. 리스트가 길수록 영향은 작아진다. 함수에 `requires a.len == b.len`을 쓰면 그 안의 `zip_map` 검사는 생략된다.

## 결과

- [`cfg_builder.rs`](../../../crates/avocet-mir/src/cfg_builder.rs)가 `zip_map` 호출 앞에 길이 비교와 `check_requires`를 넣는다. 공통 MIR에 있으므로 일반 커널, SIMD 커널, 합친 내적, GPU 전환, MLIR이 모두 같은 검사를 쓴다.
- 두 인자의 길이가 같음을 증명한 호출에서만 검사를 생략한다. 두 인자가 같은 리스트이거나, 바뀌지 않는 매개변수에 대해 함수가 `requires a.len == b.len`을 선언했을 때다. `std.par.map`과 `zip_map`의 결과는 첫 입력과 길이가 같다고 본다. `mut` 변수는 증명에 쓰지 않는다.
- JIT 진단은 호출 위치를 가리킨다. 네이티브 실행 파일은 `E3012: contract precondition failed`를 출력한다. 사용자 함수의 `requires`도 Cranelift와 LLVM에서 같은 문구를 쓰도록 맞췄다. 이전 문구에는 오류 코드가 없었다.
- MLIR에서는 호출 자리의 검사를 트랩으로만 내보내고 `assume`은 내지 않는다. `assume`을 내면 `zip_map`보다 앞에 있는 경계 검사까지 제거되었다.
- 회귀 테스트: [`compute_zip_map_lengths_e2e.rs`](../../../crates/avocet-cli/tests/compute_zip_map_lengths_e2e.rs), [`zip_map_lengths.avo`](../../../tests/ui/pass/zip_map_lengths.avo), [`contract_opt_and_scf_tests.rs`](../../../crates/avocet-codegen-mlir/tests/contract_opt_and_scf_tests.rs).
- [표준 라이브러리 API 범위 집계](2026-12-26-stdlib-api-coverage.md) 중에 발견했다.
