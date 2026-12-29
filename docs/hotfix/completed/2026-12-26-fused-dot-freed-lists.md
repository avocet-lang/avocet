# Hotfix: 합쳐진 내적이 해제된 리스트를 읽음

상태: `complete` | 담당: `Claude` | 작성일: `2026-12-26`

## 문제

### 현재 동작

`[f64]`의 내적을 `par.reduce(par.zip_map(a, b, |x, y| x * y), init, |s, v| s + v)`로 쓰면, 그 뒤에 쓰지 않는 지역 리스트의 결과가 틀렸다. 진단은 없다.

### 기대 동작

리스트를 언제 마지막으로 쓰는지와 관계없이 올바른 내적을 반환하고, 해제된 메모리를 읽지 않는다.

### 재현

```avocet
use std.par

fn dropped() -> f64 {
    let b: [f64] = [3.0, 2.0]
    return par.reduce(par.zip_map(b, b, |x, y| x * y), 0.0, |s, v| s + v)
}

fn kept() -> f64 {
    let b: [f64] = [3.0, 2.0]
    let dot = par.reduce(par.zip_map(b, b, |x, y| x * y), 0.0, |s, v| s + v)
    return dot + b[0] - 3.0
}

pub fn main() {
    println("{dropped()} {kept()}")
}
```

수정 전에는 Windows x86-64의 `avocet run`에서 `0 13`이 나왔다. 올바른 값은 `13 13`이다. 반복문에서 `push`로 만든 1000개짜리 리스트도 0이 되었다. 같은 형태를 `avocet test`와 `avocet run --release --allow-cranelift-fallback`으로 실행해도 결과가 같았다.

## 영향과 원인

- 영향: Cranelift가 만드는 JIT와 Debug, Cranelift로 대체한 Release. 리스트가 함수의 매개변수이거나 내적 뒤에도 쓰이면 맞는 값이 나온다. `[f32]`와 `x * y + 0.0`처럼 합치지 않는 식도 맞다.
- 원인: [`jit.rs`](../../../crates/avocet-codegen-cranelift/src/cfg/rvalues.rs)는 `zip_map`에서 두 리스트의 포인터만 저장하고 `reduce` 자리에서 읽었다. `avocet check --dump-mir`로 확인한 MIR은 `zip_map`, `drop(b)`, `reduce` 순서이므로 해제된 리스트를 읽었다. MIR의 해제 위치는 옳다. 합치면서 읽는 시점을 늦춘 코드 생성이 해제를 함께 늦추지 않은 것이 결함이다.
- 같은 원인으로, 초기값 식이 입력 리스트를 바꾸면 바뀐 리스트를 읽었다. 초기값은 `zip_map` 뒤에 계산하므로 결과에 영향을 주면 안 된다.
- 이 코드는 `v0.1.2`부터 있다. 예전 버전으로 재현하지는 않았다.
- 구현 결함이다. 기존 [`benchmark_simd_e2e.rs`](../../../crates/avocet-cli/tests/benchmark_simd_e2e.rs)의 내적 검사는 뒤에서 리스트를 다시 읽어 결함을 피한다.

## 범위

### 포함

- 합친 내적이 끝날 때까지 두 리스트를 유지하는 수정과 회귀 테스트.

### 제외

- 길이가 다른 입력의 처리. [별도 계획](2026-12-26-par-zip-map-length-contract.md)에서 다룬다.

## 관련 계약과 설계

- 명세: [메모리 모델](../../spec/avocet-spec.ko.md#3-메모리-모델-및-배타적-접근-규칙-mvs--perceus)
- 품질 기준: [메모리 안전성](../../quality/memory-safety.md)

## 수정 계획

1. [x] MIR의 해제 위치를 출력해 원인을 확정한다.
2. [x] 해제를 `reduce` 뒤로 미루고, 호출·쓰기·중단·반환이 사이에 있으면 합치지 않도록 고친다.
3. [x] 지역 리스트, 임시 리스트, 매개변수, 뒤에서 다시 쓰는 리스트의 회귀 테스트를 추가한다.
4. [x] 내적 벤치마크가 느려지지 않았는지 확인한다.

## 검증 및 완료 조건

모두 Windows x86-64에서 실행했다.

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 재현 사례 | 위 프로그램을 JIT, Debug, 대체 Release로 실행 | `13 13` | 세 경로 모두 `13 13` |
| 회귀 테스트 | `cargo nextest run -p avocet-cli --test fused_dot_e2e` | 모두 통과 | 2개 통과. JIT, Debug, 대체 Release의 출력이 같다. |
| JIT 메모리 | 위 테스트가 `AVOCET_STRICT_ALLOC_AUDIT=1 avocet test`를 실행 | 누수와 이중 해제 0건 | 3개 통과, 0건 |
| 네이티브 메모리 | 원소 10,000개 리스트의 내적을 1,000~80,000회 반복해 최대 메모리 측정 | 내적이 없는 대조 프로그램과 같다. | 80,000회에서 Debug 12,708KB, 대체 Release 12,716KB. 대조는 12,716KB와 12,712KB |
| 합치기 유지 | `a_fused_dot_product_allocates_only_its_input` | 중간 리스트를 만들지 않는다. | 할당 1회(입력), 해제 1회 |
| 성능 | `tests/benchmarks/simd/dot_reduce.avo`를 수정 전후의 Release 컴파일러로 빌드해 번갈아 40회씩 실행 | 회귀 없음 | 중앙값 286.4ms → 285.5ms(−0.3%). 두 실행 파일은 크기가 같고 30바이트만 다르다. |
| 코드 생성 크레이트 | `cargo nextest run -p avocet-codegen-cranelift` | 모두 통과 | 47개 통과, 2개 제외 |
| 관련 E2E | 내적, SIMD, 비동기 프레임, 맵 소유권, LLVM 대체, API 집계 테스트 | 모두 통과 | 88개 통과, 2개 제외 |
| 정적 검사 | `cargo clippy -p avocet-codegen-cranelift -p avocet-cli --all-targets -- -D warnings`, `cargo fmt --all --check` | 경고 0건 | 0건 |

엄격 할당 감사는 JIT에만 있으므로 Debug와 Release는 최대 메모리로 확인했다. 전체 회귀와 다른 플랫폼에서는 실행하지 않았다.

## 위험과 복구

- 초기값에 함수 호출, `?`, `await`이 있으면 합치지 않고 중간 리스트를 만든다. 결과는 맞지만 수정 전보다 느리다. 초기값을 먼저 지역 변수에 저장하면 합쳐진다.

## 결과

- `zip_map`과 `reduce` 사이의 해제를 `reduce`가 리스트를 읽은 직후로 미룬다. 참조 계수 연산은 늘지 않았다.
- 둘이 같은 블록에 있고 그 사이에 해제와 임시값 계산만 있을 때 합친다. 그 밖에는 일반 경로를 쓴다.
- [`fused_dot_inputs.avo`](../../../tests/ui/pass/fused_dot_inputs.avo)는 지역 리스트, 반복문으로 만든 리스트, 임시 리스트, 매개변수, 뒤에서 다시 쓰는 리스트, 반복문 안의 내적, 입력을 바꾸거나 `?`로 반환하거나 `await`로 중단하는 초기값을 검사한다. 수정 전 컴파일러에서는 실패한다.
- [`compute_fused_dot_e2e.rs`](../../../crates/avocet-cli/tests/compute_fused_dot_e2e.rs)가 이 프로그램을 세 경로로 실행한다. [`ui_jit_tests.rs`](../../../crates/avocet-codegen-cranelift/tests/ui_jit_tests.rs)는 [`fused_dot_allocations.avo`](../../../tests/ui/pass/fused_dot_allocations.avo)의 할당 횟수를 센다.
- [표준 라이브러리 API 범위 집계](2026-12-26-stdlib-api-coverage.md) 중에 발견했다.
