# Hotfix: MIR 숫자 변환의 명시적 타입 표현

상태: `complete` | 담당: `Codex` | 작성일: `2026-12-26`

## 문제

### 현재 동작

수정 전에는 좁은 정수의 범위 검사와 숫자 변환을 MIR이 `u8(...)` 같은 이름의 일반 호출(`MirRvalue::Call { callee: "u8" }`)로 표현했다. 각 백엔드는 이 문자열을 다시 해석해 결과 타입을 정했다. 현재는 피연산자와 목적 타입을 가진 `NumericConvert`를 쓴다.

이 때문에 튜플의 좁은 정수 필드에 대한 `t.0 += 10`이 LLVM에서 실패했다. 필드나 원소의 검사는 결과를 쓰지 않는 `MirInst::Eval`이라 기대 타입이 없고, LLVM 하강은 결과를 `AvocetObj` 포인터로 정했다. `--release` 빌드 실패는 `dacdb3a`에서 고쳤지만, 고친 방법도 호출 이름에서 타입을 추론하는 것이다. 구조적 원인은 남아 있다.

### 기대 동작

- MIR의 숫자 변환은 목적 타입을 직접 가진 연산이며, 백엔드는 이름을 해석하지 않는다.
- 결과를 쓰는지, 대상이 지역 변수·필드·원소 중 무엇인지와 관계없이 결과 타입이 같다.
- 모든 정수·실수 타입의 관찰 가능한 동작과 진단(`E3021`)은 바뀌지 않는다.

### 재현

```avocet
pub fn main() {
    let mut t = (u8(1), "x")
    t.0 += 10
    println("{t.0}")
}
```

`avocet run --release`는 `dacdb3a` 이전에 실패했고 지금은 `11`을 출력한다.

`dacdb3a`의 코드로 빌드한 `target/debug/avocet.exe`를 Windows x86_64에서 실행한 결과다.

| 대상 | 타입 | JIT·Release `+=` | 범위 초과 |
| --- | --- | --- | --- |
| 지역 변수 | 정수 8종, `f32`, `f64` | 통과 | 미실행 |
| 튜플 필드 `v.0` | 위와 같음 | 통과 | `u8`·`i8`·`u32`·`i32`에서 `E3021` |
| Record 필드 `v.n` | 위와 같음 | 통과 | 위와 같음 |
| Record 안의 튜플 `v.p.0` | 위와 같음 | 통과 | 위와 같음 |
| 중첩 튜플 `(v.0).0`, 튜플 안의 Record `v.0.n`, 리스트 안의 튜플 `v[0].0` | `u8` | 통과 | 미실행 |

`v.0.0`은 `0.0`을 실수로 읽어 `E1021`이다. 구문 분석의 문제이므로 이 계획에서 제외한다. 리스트 원소의 실패는 [별도 계획](2026-12-26-element-compound-assignment.md)에서 다룬다.

## 영향과 원인

- 영향받는 기능: 숫자 변환, 좁은 정수 산술의 범위 검사, 복합 대입. 현재 알려진 사용자 실패는 없고, 같은 종류의 결함이 다시 생길 수 있는 구조다.
- 원인: [`check_narrow_results`](../../../crates/avocet-codegen-cranelift/src/support/ownership.rs)가 `ty.to_string()`을 `callee`로 넣는다.
- 근거: `Ty::from_primitive_name`으로 이름을 다시 해석하는 곳이 [`jit.rs`](../../../crates/avocet-codegen-cranelift/src/checked_ops.rs), [`jit_ownership.rs`](../../../crates/avocet-codegen-cranelift/src/support/ownership.rs), [`lower.rs`](../../../crates/avocet-codegen-mlir/src/lower.rs), [`llvm_lower.rs`](../../../crates/avocet-codegen-mlir/src/llvm_lower.rs)에 있다. `jit.rs`의 두 곳은 해석에 실패하면 `I64`로 처리한다.
- 공통 로직 여부: `dacdb3a`의 수정은 튜플 전용이 아니라 모든 숫자 타입의 변환 호출에 적용된다. 다만 LLVM에서 Record 필드의 복합 대입은 `lower.rs`의 `CompoundAssign` 하강이 따로 만드는 검사도 거치므로, 검사를 만드는 경로가 둘이다.
- 구분: 구현 결함이다. 명세 변경은 필요 없다.
- 2026-12-26 현재 소스 재현: `fn convert(x: i64) -> u8 { u8(x) }`의 CFG 덤프는 `_t0 = u8(x)`다. 명시적 `numeric_convert<u8>` 덤프를 요구하는 임시 MIR 테스트를 `cargo nextest run -p avocet-mir --test typed_numeric_conversion_tests`로 실행해 실패를 확인했다. 테스트는 구현 전 임시 재현이므로 저장소에는 남기지 않았다.
- HIR의 `BuiltinCast(Ty)`는 [`cfg_builder.rs`](../../../crates/avocet-mir/src/cfg_builder.rs)에서 호출 이름으로 바뀐다. 새 연산은 탈출 분석·Perceus·FBIP의 피연산자 추적과 네이티브 트랩 등록, MLIR 및 WASM 하강까지 함께 전환해야 한다.

## 범위

### 포함

- 목적 타입을 가진 MIR 숫자 변환 연산과, 이를 만들고 읽는 모든 MIR 패스·백엔드의 전환.
- 이름으로 숫자 변환을 판별하는 백엔드 코드와 `dacdb3a`의 추론 분기 제거.
- 필드 범위 검사를 만드는 경로의 중복 검토.

### 제외

- `v.0.0` 구문, 리스트 원소 복합 대입 지원, 변환 의미론의 변경.
- HIR의 이름 해석. 소스의 `u8(x)`를 변환으로 판별하는 정상적인 위치다.

## 관련 계약과 설계

- 명세: [영문](../../spec/avocet-spec.md)·[한국어](../../spec/avocet-spec.ko.md)의 정수 산술과 변환 규칙(`E3021`).
- 설계: [값 표현](../../design/codegen/value-representation.md), [LLVM](../../design/codegen/llvm.md), [ADR-0007](../../adr/0007-checked-integer-arithmetic.md). MIR 연산이 바뀌므로 구현 전에 값 표현 설계를 검토하고 고친다.
- 기존 회귀 테스트: [`numerics_sized_integer_overflow_e2e.rs`](../../../crates/avocet-cli/tests/numerics_sized_integer_overflow_e2e.rs), [`numerics_integer_boundary_matrix_e2e.rs`](../../../crates/avocet-cli/tests/numerics_integer_boundary_matrix_e2e.rs).

## 수정 계획

1. [x] 변환 생성·판별과 탈출 분석, Perceus, FBIP, 고유성, 인라인, 단형화, 객체 캐시 키 및 덤프를 검토한다.
2. [x] 값 표현 설계와 목적 타입을 가진 MIR 연산을 추가한다.
3. [x] 변환과 범위 검사 생성 및 Cranelift, LLVM, WASM 하강을 전환한다.
4. [x] 변환의 이름 기반 판별과 `dacdb3a`의 추론 분기를 제거한다.
5. [x] 위 표의 대상과 숫자 타입에 대한 정상·범위 초과 회귀 테스트를 추가한다.

명시적 변환은 스칼라를 읽고 소유권을 이전하지 않지만 트랩할 수 있다. FBIP는 이를 이동 장벽으로 취급한다. 트리 MIR에서 동작하는 인라인·단형화와 지문은 기존 `BuiltinCast(Ty)`를 유지한다. Record 복합 대입 검사는 `check_narrow_results`가 Record 필드의 타입을 조회하지 못하므로 LLVM 쪽 별도 검사를 유지하되 같은 타입 속성 변환으로 내린다. 객체 캐시는 CLIF와 LLVM IR을 키로 하므로 별도 버전 변경이 필요하지 않다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 재현 사례 | [`numerics_typed_numeric_conversion_e2e.rs`](../../../crates/avocet-cli/tests/numerics_typed_numeric_conversion_e2e.rs), JIT·Debug·실제 LLVM Release·Wasmtime | 결과와 정수 `E3021` 일치 | 10개 타입 × 7개 대상 정상, 8개 정수 타입 × 7개 대상 오버플로 통과. 실수 오버플로는 각 대상에서 무한대 확인. JIT 진단의 타입·행·열 확인 |
| 이름 기반 판별 제거 | 두 코드 생성 크레이트에서 `from_primitive_name` 검색 | MIR 변환을 이름으로 판별하는 코드 0건 | 통과. 남은 해석은 별도 `$numeric_clamp` 연산 |
| 관련 회귀 | `cargo nextest run -p avocet-mir -p avocet-codegen-cranelift -p avocet-codegen-mlir` 및 CLI 선택 테스트 | 새 실패 0건 | 181개 통과(기존 속도 측정 2개 기본 제외). LLVM·Wasmtime 필수 CLI 148개와 추가 행렬·캐시 5개 통과 |
| 포맷·문서 검사 | `cargo fmt --check`, `.venv\Scripts\python.exe tools/check-docs.py` | 문제 0건 | 통과 |

## 위험과 복구

- 회귀 가능성: `Call`을 불투명한 호출로 다루던 최적화·소유권 패스가 새 연산을 빠뜨릴 수 있다. 와일드카드 분기를 확인한다.
- 복구: 이 변경만 되돌리면 `dacdb3a`의 동작으로 돌아간다.

## 결과

CFG 변환은 목적 타입과 피연산자를 보유하고, LLVM은 타입 속성을 가진 `avocet.numeric_convert`를 쓴다. Cranelift와 WASM도 목적 타입으로 변환과 범위 검사를 내린다. 수정 전 CFG 회귀는 실패했고 수정 후 통과했다. Windows x86_64에서 위 테스트를 실행했으며 다른 호스트는 검증하지 않았다. 전체 워크스페이스 회귀는 이 hotfix에서 실행하지 않았다.
