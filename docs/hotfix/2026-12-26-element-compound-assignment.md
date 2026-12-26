# Hotfix: 원소와 필드 복합 대입의 네이티브 지원 누락

상태: `draft` | 담당: `Codex` | 작성일: `2026-12-26`

## 문제

### 현재 동작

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

세 대입은 각각 단독으로도 실패한다.

```text
error[E4017]: Native code for 'x86_64-pc-windows-msvc' does not support this statement in this body yet.
```

`xs[0] = xs[0] + 10`은 `u8`에서도 통과하므로 임시로 쓸 수 있다. 맵 값 `m["a"] += 10`과 리스트 안의 튜플 `v[0].0 += 10`은 `u8`에서 통과한다.

## 영향과 원인

- 영향: Cranelift JIT·Debug와 LLVM Release. WASM은 위 연산을 모두 처리한다.
- 원인: [`jit_ownership.rs`](../../crates/avocet-codegen-cranelift/src/jit_ownership.rs)의 `CompoundAssign` 지원 판정이 두 가지를 제한한다.
  - `Index` 대상은 원소가 `I64`·`U64`·`F64`·`F32`일 때만 허용한다.
  - `Index`와 `Field` 대상은 `+=`, `-=`, `*=`, `/=`만 허용한다.
- 가설: `v[0].n`은 타입과 관계없이 실패하므로 다른 조건(`place_supported` 또는 `mut_root_ok`)이 원인일 수 있다. 첫 단계에서 확인한다.
- 구분: 구현 결함이다. 명세는 필드·원소의 복합 대입과 중첩 대입을 허용한다.

## 범위

### 포함

- 위 표의 모든 조합과, 모든 정수·실수 타입 및 명세상 유효한 연산자.
- 지원 판정만 넓히지 않고 각 하강의 읽기 폭, 부호 확장, 저장 폭과 검사를 함께 맞춘다.

### 제외

- [복합 대입의 왼쪽 값 평가 시점](2026-12-26-compound-assignment-evaluation.md)의 결정.
- [필드와 원소를 가변 인자로 전달](2026-12-26-mutable-place-arguments.md).

## 관련 계약과 설계

- 명세: [영문](../spec/avocet-spec.md)·[한국어](../spec/avocet-spec.ko.md)의 배타적 접근 규칙, 정수 산술과 비트 연산 규칙.
- 설계: [값 표현](../design/codegen/value-representation.md), [Cranelift](../design/codegen/cranelift.md), [ADR-0014](../adr/0014-list-index-write-bounds.md).
- 선행: [숫자 변환의 명시적 타입 표현](completed/2026-12-26-typed-numeric-conversion.md). 원소의 범위 검사도 같은 변환을 쓰므로 먼저 끝낸다.
- 기존 사례: [완료된 필드 인덱스 원소 대입](completed/2026-12-25-field-index-list-write.md).

## 수정 계획

1. [ ] 대상·타입·연산자 조합을 실행해 실패 목록과 각 거부 조건을 확정한다.
2. [ ] 지원 판정과 Cranelift 하강을 고친다.
3. [ ] LLVM 하강에서 같은 조합을 확인하고 고친다.
4. [ ] 공유된 리스트의 쓰기 시 복사, 인덱스 식의 1회 평가, 범위 밖 인덱스를 검증한다.
5. [ ] 회귀 테스트를 추가하고 관련 문서를 고친다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 재현 사례 | 위 프로그램을 JIT, Debug·Release 실행 파일, WASM에서 실행 | 모두 `11 11 2` | 미실행 |
| 조합 | 대상 × 숫자 타입 × 연산자 회귀 테스트 | 모든 백엔드의 결과가 일치 | 미실행 |
| 오류와 소유권 | 범위 초과, 0 나누기, 시프트 횟수, 범위 밖 인덱스, 공유 리스트 | 명세의 트랩 코드, 원본 리스트 불변 | 미실행 |
| 관련 회귀 | `cargo nextest run -p avocet-codegen-cranelift -p avocet-codegen-mlir`과 `avocet-cli`의 대입·숫자 테스트 | 새 실패 0건 | 미실행 |
| 포맷·문서 검사 | `cargo fmt --check`, `python tools/check-docs.py` | 문제 0건 | 미실행 |

## 위험과 복구

- 회귀 가능성: 좁은 원소를 워드 폭으로 저장하면 이웃 원소를 덮어쓴다. 원소가 여러 개인 리스트로 확인한다.
- 복구: 지원 판정을 되돌리면 `E4017` 거부로 돌아간다.

## 결과

미착수.
