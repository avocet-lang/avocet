# Hotfix: WASM이 구조체 invariant를 검사하지 않음

상태: `complete` | 담당: `미정` | 작성일: `2026-12-26`

## 문제

### 현재 동작

`invariant`를 어긴 값을 만들거나 필드에 대입해도 `wasm32-wasip2` 프로그램이 오류 없이 계속 실행된다. `check --target wasm32-wasip2`와 `build`도 통과한다. [WASM 설계](../../design/codegen/wasm.md)와 [타깃 지원](../../reference/target-support.md)은 `invariant`가 빌드에 실패한다고 적고 있어 문서와도 다르다.

### 기대 동작

네이티브처럼 위반한 지점에서 `E3014`로 중단하거나, 지원하지 못하는 조건은 빌드 전에 `E4017`로 거부한다. 조용히 통과하지 않는다.

### 재현

```avocet
struct A {
    v: i64
    invariant v >= 0
}

fn neg() -> i64 { return -1 }

pub fn main() {
    let a = A { v: neg() }
    println(a.v)
}
```

`avocet run`은 `E3014`로 중단한다. `avocet check --target wasm32-wasip2`는 오류 0건이고, `avocet build --target wasm32-wasip2`로 만든 컴포넌트는 `wasmtime run`에서 `-1`을 출력한다. 생성 뒤의 필드 대입(`a.v = 500`, `invariant v < 42`)도 같다. (Windows x86-64)

## 영향과 원인

- 영향받는 타깃: WASM. Cranelift와 LLVM Release는 검사한다.
- 원인: [`lower.rs`](../../../crates/avocet-codegen-mlir/src/lower.rs)의 `ContractCheck` 하강은 WASM에서 `operand`를 조건값으로 썼다. `invariant`의 `operand`는 검사할 레코드이므로 포인터를 조건값으로 오인해 위반을 놓쳤다. 네이티브의 필드 기반 조건 하강을 WASM에도 연결하고, 조건을 안전하게 하강할 수 없으면 거부하도록 수정했다.
- 구현 결함이다.

## 범위

### 포함

- 레코드 생성, 필드 대입, `mut` 인자 전달 뒤와 함수 진입·종료의 `invariant` 검사.

### 제외

- `old(...)`와 트랩 진단의 소스 위치 전달.

## 관련 계약과 설계

- 명세: [영문](../../spec/avocet-spec.md)·[한국어](../../spec/avocet-spec.ko.md)의 계약 절
- 설계: [WASM](../../design/codegen/wasm.md), [백엔드 일치 기준](../../quality/backend-parity.md)

## 수정 계획

1. [x] 네이티브 Release가 쓰는 레코드 필드 기반 조건 하강을 WASM에서도 쓸 수 있는지 확인한다.
2. [x] 검사 또는 `E4017` 진단을 구현하고 회귀 테스트를 추가한다.
3. [x] 두 문서의 현재 상태 문구를 결과에 맞춘다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 재현 사례 | `AVOCET_REQUIRE_WASMTIME=1 cargo test -p avocet-cli --test wasm_cli_e2e wasm_invariant_ -- --nocapture`; `cargo test -p avocet-codegen-mlir --test wasm_wit_tests`; `cargo test -p avocet-cli --test remediation_r3_e2e generic_record_invariants_trap_on_construction_and_assignment -- --exact --nocapture` | 모두 `E3014`이거나 WASM은 빌드 전 `E4017` | Windows에서 WASM 5개, WIT 12개, 네이티브 JIT·Debug·Release 회귀 통과. 원본 사례의 LLVM Release는 `--verbose`에서 `llvm-fns=2/2`를 확인하고 `E3014`로 종료. Linux·macOS 미실행 |
| 문서 검사 | `.venv\Scripts\python.exe tools/check-docs.py` | 문제 0건 | 381개 문서, 문제 0건 |

## 위험과 복구

- 회귀 가능성이 있는 영역: 위 범위의 하강 경로와 이를 공유하는 백엔드.
- 실패 시 복구: 해당 변경을 되돌린다. 확인되지 않은 우회책을 완료로 표시하지 않는다.

## 결과

WASM은 생성·필드 대입·`mut` 인자와 함수 경계의 불변식을 검사하며 위반 시 `E3014` 트랩 코드를 남긴다. 단락 논리 연산, 함수 호출, 중첩 필드 접근 등 안전하게 하강하지 못하는 조건은 `check`와 `build`에서 `E4017`로 거부한다. 정상 값, COW, 좁은 정수·제네릭·직접 가져온 레코드와 공개 함수 진입을 검증했다. 직접 가져오지 않은 모듈의 불변식 누락은 [별도 계획](../2026-12-26-transitive-record-invariant.md)으로 남는다.
