# Hotfix: 원소와 필드 복합 대입의 네이티브 지원 누락

상태: `complete` | 담당: `Codex` | 작성일: `2026-12-26`

## 문제

### 수정 전 동작

`check`를 포함한 프런트엔드가 받아들이고 WASM에서는 동작하는 복합 대입을 네이티브 코드 생성이 `E4017`로 거부한다. JIT과 `--release`가 같다.

| 대상 | 실패하는 경우 |
| --- | --- |
| 리스트 원소 `v[0]`, `v.n[0]`, `v.0[0]`, `v[0][0]` | 원소가 `i8`·`i16`·`i32`·`u8`·`u16`·`u32`일 때 |
| 리스트 안의 Record 필드 `v[0].n` | 확인한 모든 타입(`i64`, `i32`, `u8`, `f32`) |
| 리스트 원소, Record 필드, 튜플 필드 | `%=`, `&=`, `<<=`. `i64`에서도 실패 |

처음 보고된 것은 리스트 원소의 좁은 정수뿐이며, 나머지는 이 계획을 쓰면서 찾았다.

### 기대 동작

명세가 허용하는 모든 복합 대입 연산자가 지역 변수, 필드, 원소와 그 중첩에서 같은 결과를 낸다. 범위 초과는 `E3021`, 0으로 나누기는 `E3020`, 잘못된 시프트 횟수는 `E3024`다.

### 재현

```avocet
struct R { n: i64 }

pub fn main() {
    let mut xs = [u8(1)]
    xs[0] += 10
    let mut rs = [R { n: 1 }]
    rs[0].n += 10
    let mut r = R { n: 5 }
    r.n %= 3
    println("{xs[0]} {rs[0].n} {r.n}")
}
```

수정 전 세 대입은 각각 단독으로도 실패했다.

```text
error[E4017]: Native code for 'x86_64-pc-windows-msvc' does not support this statement in this body yet.
```

`xs[0] = xs[0] + 10`은 `u8`에서도 통과하므로 임시로 쓸 수 있다. 맵 값 `m["a"] += 10`과 리스트 안의 튜플 `v[0].0 += 10`은 `u8`에서 통과한다.

## 영향과 원인

- 영향: Cranelift JIT·Debug와 LLVM Release. WASM은 위 연산을 모두 처리한다.
- 수정 전 원인: [`jit_ownership.rs`](../../../crates/avocet-codegen-cranelift/src/support/ownership.rs)의 `CompoundAssign` 지원 판정이 두 가지를 제한한다.
  - `Index` 대상은 원소가 `I64`·`U64`·`F64`·`F32`일 때만 허용한다.
  - `Index`와 `Field` 대상은 `+=`, `-=`, `*=`, `/=`만 허용한다.
- `v[0].n`: 탈출 분석이 `rs`를 스택 리스트로 승격한 상태에서 `CompoundAssign` 필드 분기의 `mut_root_ok`가 `stack_lists`에 포함된 루트를 거부한다. 계측 재현에서 `place_supported=true`, `has_map_step=false`, `mut_root_ok=false`, 필드 베이스 타입은 `R`이었다. 중첩 쓰기에서 COW가 자식을 교체할 수 있으므로 컨테이너가 교체된 자식을 소유하도록 탈출 분석에서 힙에 유지한다.
- 원소 산술 범위 검사를 저장 후 원소를 다시 읽어 수행하면 자연 폭 저장으로 이미 잘린 오버플로를 놓친다. 계산값을 임시에 두고 `NumericConvert`로 검사한 뒤 저장한다. `%=`는 Cranelift의 0 나누기 트랩 등록에서도 빠져 있었다.
- 구분: 구현 결함이다. 명세는 필드·원소의 복합 대입과 중첩 대입을 허용한다.

## 범위

### 포함

- 위 표의 모든 조합과, 모든 정수·실수 타입 및 명세상 유효한 연산자.
- 지원 판정만 넓히지 않고 각 하강의 읽기 폭, 부호 확장, 저장 폭과 검사를 함께 맞춘다.

### 제외

- [복합 대입의 왼쪽 값 평가 시점](2026-12-26-compound-assignment-evaluation.md)의 결정.
- [필드와 원소를 가변 인자로 전달](2026-12-26-mutable-place-arguments.md).

## 관련 계약과 설계

- 명세: [영문](../../spec/avocet-spec.md)·[한국어](../../spec/avocet-spec.ko.md)의 배타적 접근 규칙, 정수 산술과 비트 연산 규칙.
- 설계: [값 표현](../../design/codegen/value-representation.md), [Cranelift](../../design/codegen/cranelift.md), [ADR-0014](../../adr/0014-list-index-write-bounds.md).
- 선행: [숫자 변환의 명시적 타입 표현](2026-12-26-typed-numeric-conversion.md). 원소의 범위 검사도 같은 변환을 쓰므로 먼저 끝낸다.
- 기존 사례: [완료된 필드 인덱스 원소 대입](2026-12-25-field-index-list-write.md).

## 수정 계획

1. [x] 수정 전 새 회귀 테스트로 JIT 거부를 재현하고 `rs[0].n`의 거부 조건을 계측했다.
2. [x] 지원 판정, 스택 승격, 저장 전 범위 검사와 나머지의 0 나누기 트랩을 고친다.
3. [x] LLVM 하강의 좁은 대상 검사를 일반화하고 실제 LLVM 실행을 확인한다.
4. [x] 공유 리스트와 공유 Record, 인덱스 식 1회 평가, 범위 밖 인덱스를 네 백엔드에서 검증했다.
5. [x] 회귀 테스트와 스택 승격 설계를 갱신하고 관련 검사들을 실행했다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 재현 사례 | `element_compound_backends`의 동일한 세 대입과 결과 어설션 | 네 백엔드에서 `11 11 2` | 통과: JIT·Debug·실제 LLVM Release·WASM에서 각 값 확인 |
| 조합 | `AVOCET_TEST_REQUIRE_LLVM=1 cargo nextest run -p avocet-cli --test element_compound_e2e` | 모든 백엔드의 결과가 일치 | 통과: 정수 8종, 리스트·Record·튜플·중첩 및 실수 사례, JIT·Debug·실제 LLVM Release·WASM |
| 오류와 소유권 | 같은 테스트의 `element_compound_traps_match`, `element_compound_backends` | 명세의 트랩 코드, 원본 리스트 불변 | 통과: 네 백엔드에서 E3021·E3020·E3024·E3023 및 공유 원본·이웃 원소·인덱스 1회 평가 확인 |
| 관련 회귀 | `cargo nextest list`로 테스트를 빌드한 뒤 `--binaries-metadata`와 `--cargo-metadata`로 세 묶음 병렬 실행 | 새 실패 0건 | MIR 89개, Cranelift·MLIR 92개, CLI의 `typed_numeric_conversion_e2e`·`field_index_list_write_e2e`·`numeric_w5_e2e`·`cor6_integer_e2e` 133개 통과. 기본 제외된 속도 측정 2개는 실행하지 않음 |
| 포맷·문서 검사 | `cargo fmt --check`, `.venv\Scripts\python.exe tools/check-docs.py` | 문제 0건 | 통과 |

## 위험과 복구

- 회귀 가능성: 좁은 원소를 워드 폭으로 저장하면 이웃 원소를 덮어쓴다. 원소가 여러 개인 리스트로 확인한다.
- 복구: 지원 판정을 되돌리면 `E4017` 거부로 돌아간다.

## 결과

수정 전 새 회귀 테스트는 JIT의 미지원 오류로 실패했고 수정 후 통과했다. `AVOCET_TEST_REQUIRE_LLVM=1`과 `AVOCET_STRICT_ALLOC_AUDIT=1`로 새 테스트 2개를 실행해 실제 LLVM 사용, JIT·Debug·Release·WASM의 값·트랩, 공유 원본 및 이웃 원소 보존을 확인했다. 왼쪽 값 읽기 시점은 바꾸지 않았다.

- [Cranelift 지원 판정과 범위 검사](../../../crates/avocet-codegen-cranelift/src/support/ownership.rs), [나머지 트랩 등록](../../../crates/avocet-codegen-cranelift/src/cfg/insts.rs), [LLVM 하강](../../../crates/avocet-codegen-mlir/src/lower.rs)을 수정했다.
- [탈출 분석](../../../crates/avocet-mir/src/escape.rs)과 [스택 승격 설계](../../design/memory/stack-promotion.md)를 갱신했다.
- [회귀 테스트](../../../crates/avocet-cli/tests/language_element_compound_assignment_e2e.rs)는 정수 8종과 실수, 필드·원소·중첩, COW, 단일 평가, 범위 오류를 검사한다.
- Windows x86_64에서 검증했다. Linux·macOS 및 다른 CPU에서 실행하지 않았고, 지시에 따라 전체 워크스페이스 회귀도 실행하지 않았다.
