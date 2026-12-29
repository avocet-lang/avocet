# 0.1.2 주간 작업 계획

## Objective

CLI 명령 사이의 진단 차이를 없앤다. 정수 산술 오버플로와 `requires` 위반을 지원 백엔드에서 일관되게 진단하고 실행을 중단한다. `u64` 본문을 소유권 분석 경로로 옮기고 트리 방출기를 제거해 실행 픽스처 전체가 엄격 할당 감사를 통과하도록 한다. 작업 범위와 항목별 완료 조건은 [개선 계획의 1단계](milestone-0.1.md)를 따른다.

## Related Documents

- [기술 부채](technical-debt.md)와 [0.1.1 릴리스 게이트](../reports/release-validation/v0.1.1-release-gate.md)
- [영문 명세](../spec/avocet-spec.md), [한국어 명세](../spec/avocet-spec.ko.md), [진단 코드](../reference/diagnostics.md)
- [MIR 검사와 최적화](../design/mir/optimization-pipeline.md), [Cranelift](../design/codegen/cranelift.md), [LLVM Release](../design/codegen/llvm.md), [WASM](../design/codegen/wasm.md)
- [공통 릴리스 기준](../quality/release-criteria.md)과 [릴리스 절차](../guides/contributing/release-process.md)

## Tasks

### 0.1.2-w1 — CLI 진단과 성능 기준선

- [x] **COR-2, COR-3, COR-4.** 0.1.1에서 결함을 재현했다. `use std.regex`는 `E4002`를, 미지원 맵 값은 `check`·`run`·`build`에서 같은 `E4017`을 보고한다. `pop`에 대한 `map` 자동 패치를 제거했다. 세 결함과 정상 입력의 회귀 테스트를 통과했다. [모듈 e2e](../../crates/avocet-cli/tests/packages_modules_and_imported_invariants_e2e.rs) · [검사·빌드 일치 e2e](../../crates/avocet-cli/tests/cli_check_build_parity_e2e.rs)
- [x] **COR-6 준비.** `v0.1.1`의 `numeric_loop`와 `parser_scan`에서 LLVM `i64` 검사 후보를 비교했다. 출력 체크섬, 실행 시간, 실제 백엔드와 재현 명령을 기록했다. 기존 순환 동작과 연산별 경계 조건은 RFC 초안에 정리했다. [측정 보고서](../reports/benchmarks/0.1.2-w1-checked-i64-llvm.md) · [RFC-0007](../rfcs/0007-checked-integer-arithmetic.md)

### 0.1.2-w2 — `u64` 소유권 경로와 트리 방출기 제거

- [x] **COR-5 소유권 경로 전환.** `u64` 바인딩과 반환값을 힙 값과 함께 CFG에서 처리한다. 정상 반환과 조기 반환의 결과를 JIT·Debug·Release에서 비교하고 JIT의 할당 감사를 통과했다. [회귀 테스트](../../crates/avocet-cli/tests/language_ui_fixtures_and_native_values_e2e.rs)
- [x] **기존 실행 게이트 검증.** 기존 회귀 게이트가 검사하는 픽스처 190개에 `AVOCET_STRICT_ALLOC_AUDIT=1`을 적용해 `E4017`과 `W4019`가 없는지 확인했다. [메모리 안전성 기준](../quality/memory-safety.md)
- [x] **COR-5 트리 방출기 제거.** `ffi.pin`, `PinGuard.release`, `ffi.addr_of`, `ffi.read_field`와 `mut str` 리터럴 재대입을 CFG 경로로 옮겼고, 독립 네이티브 HIR 계약 래퍼(`jit_contracts.rs`), 네이티브 CFG `std.par` SIMD·GPU 하강(`jit_par.rs`), 순수 스칼라·지역 `const`·`mut` 힙 매개변수 재대입·`[Record]` enum 페이로드·좁은 정수 리스트 원소 대입을 모두 CFG 경로로 통합한 뒤 레거시 트리 방출기(`compile_tree_fn`·`FnTranslator`)를 제거했다. `avocet-mir`·`avocet-codegen-cranelift`·`avocet-cli` 전체 테스트와 `AVOCET_STRICT_ALLOC_AUDIT=1`을 통과했다. [C FFI 테스트](../../crates/avocet-codegen-cranelift/tests/ffi_c_tests.rs) · [Cranelift 설계](../design/codegen/cranelift.md)
- [x] **COR-5 트리 방출기 제거 후 누락된 CFG 지원 보완.** 제거 직전 커밋(`41b5621^`)과 비교해 트리 방출기만 처리하던 형태를 찾아 CFG 경로로 옮겼다. 모든 정수 폭과 `f64`·`f32`의 리터럴 패턴을 명시적 CFG 검사로 하강하고, `Ok(none)`·`Some(none)` 생성, 서로 중첩된 `T?`·`Result<T, E>`(`Result<T?, E>`, `T??`, `Result<T, E>?`, `Result<Result<T, E>, E>`), 레코드 필드·튜플 원소·리스트 원소·enum 페이로드의 옵션과 `Result`, 레코드의 튜플 필드와 튜플·옵션·`Result`·리스트의 리스트 필드, 타입 매개변수로 만든 제네릭 enum 페이로드(`Tabs([Msg])`)를 네이티브로 실행한다. 모든 필드가 `bool`인 레코드의 쓰기 시 복사가 해제와 다른 정렬로 할당하던 결함(`layout_mismatch`)도 고쳤다. 검사 전용 하강(`lower_and_check`)의 MIR을 JIT으로 실행해 트리 방출기에 기대던 [Python FFI 테스트](../../crates/avocet-codegen-cranelift/tests/ffi_py_tests.rs)는 코드 생성용 하강을 쓰도록 고쳤다. JIT·`run`·Debug·Release와 엄격 할당 감사를 통과했다. 남은 형태와 `check`의 사전 검사는 [기술 부채](technical-debt.md)에 기록했다. [리터럴 패턴 픽스처](../../tests/ui/pass/literal_patterns_all_widths.avo) · [중첩 값 픽스처](../../tests/ui/pass/nested_tagged_values.avo) · [백엔드 비교 e2e](../../crates/avocet-cli/tests/language_ui_fixtures_and_native_values_e2e.rs)
- [x] **COR-5 `Option<Struct>`·`Option<str>` 소유권 CFG 지원 보완.** 비재귀 `Option<Struct>` 구조체 필드(및 FBIP `DropReuse`), `Option<Struct>`의 클로저 캡처·리스트·튜플·enum 페이로드, `Option<str>`·`Option<Struct>` 구조체 필드 및 리스트 원소의 `none` 직접 대입을 네이티브 소유권 CFG 경로에서 지원한다. `check`·`test`·`run`·`build`(Debug·Release)와 엄격 할당 감사를 통과했다. [회귀 픽스처](../../tests/ui/pass/option_struct_and_str_fn_values.avo) · [함수 저장 e2e](../../crates/avocet-cli/tests/language_function_value_storage_e2e.rs) · [함수 값 설계](../design/codegen/function-values.md) · [Cranelift 설계](../design/codegen/cranelift.md)

### 0.1.2-w3 — WASM 계약과 좁은 정수 검사

- [x] **COR-1.** 정상 입력, `requires` 위반, 좁은 정수의 오버플로를 재현한 뒤 WASM 실행 검사를 구현한다. `cargo test --locked -p avocet-cli --test wasm_cli_e2e`를 `AVOCET_REQUIRE_WASMTIME=1`로 실행해 정상 결과와 위반 시 중단·진단을 네이티브와 비교한다. [WASM e2e](../../crates/avocet-cli/tests/wasm_cli_e2e.rs) · [백엔드 일치 기준](../quality/backend-parity.md)
  - 검증: Wasmtime CLI 51.0.1·Python Wasmtime 51.0.0 필수 실행 suite 13/13 통과. Core Node.js 회귀는 [초기 보고서](../reports/release-validation/0.1.2-w3-wasm-contract-checks.md)에, 재검증 및 남은 개발 의존성 제약은 [후속 보고서](../reports/release-validation/0.1.2-w3-wasmtime-verification.md)에 기록했다.
- [x] **COR-6 준비 완료.** 2026-12-17 프로젝트 관리자가 [ADR-0007](../adr/0007-checked-integer-arithmetic.md)의 산술 규칙을 승인했다. 영문·한국어 명세와 관련 설계, 백엔드 일치 기준에 반영하고 [RFC-0007 경계값 행렬](../rfcs/0007-checked-integer-arithmetic.md#verification)을 준비했다. 64비트 실행 구현과 테스트 활성화는 0.1.2-w4의 작업이다.
- [x] **LANG-7 사전 검토(후속 0.1.4 작업).** 최신 Windows 네이티브 CLI에서 [`option_more_cases.avo`](../../tests/option_test/option_more_cases.avo)의 85·91행 Map 바인딩 `E4017` 두 건을 재현했다. [RFC-0008](../rfcs/0008-generic-map-value-storage.md)의 범위·ABI 이관·메모리 및 성능 검증 기준에 따라 별도 구현한다. 기존 COR-5 완료 판정은 변경하지 않으며, 범용 Map 구현은 [0.1.4 주차별 일정](schedule-0.1.4.md)에서 진행한다. 이 사전 검토는 COR-1~COR-6 릴리스의 추가 필수 게이트가 아니다.

### 0.1.2-w4 — 모든 정수 타입의 오버플로 일치

정수 실행 경계와 상수 진단, 실제 LLVM Release와 Wasmtime 회귀, 동일 CPU 성능 비교를 검증했다. [COR-6 검증 보고서](../reports/release-validation/0.1.2-w4-checked-integer-arithmetic.md)

- [x] **COR-6 실행 검사.** 8개 정수 타입의 기본 산술, 복합 대입, 부호 반전, 나눗셈·나머지에서 경계값과 범위 초과 동작을 Cranelift JIT·Debug, 폴백 없는 LLVM Release, Wasmtime에서 확인했다. 소유권·FBIP와 COR-1 WASM 회귀도 통과했다. [정수 경계값 e2e](../../crates/avocet-cli/tests/numerics_integer_boundary_matrix_e2e.rs) · [검증 보고서](../reports/release-validation/0.1.2-w4-checked-integer-arithmetic.md)
- [x] **상수 진단 일치.** 전역·지역 `const` 초기화의 범위 초과와 0 나누기·나머지가 `check`·`run`·`build`에서 같은 구조화된 진단 코드와 소스 위치로 보고됨을 확인했다. [회귀 e2e](../../crates/avocet-cli/tests/numerics_integer_boundary_matrix_e2e.rs) · [LLVM 진단 e2e](../../crates/avocet-cli/tests/llvm_values_and_traps_e2e.rs)
- [x] **명세·설계·진단 반영.** 승인된 산술 규칙과 백엔드 하강 계약을 영문·한국어 명세, 값 표현 설계, 진단 코드 표, 백엔드 일치 기준에 반영했다. [ADR-0007](../adr/0007-checked-integer-arithmetic.md) · [값 표현 설계](../design/codegen/value-representation.md)
- [x] **동일 CPU 성능 재측정.** Intel Core i7-9700KF에서 `v0.1.1`과 실제 검사 구현을 같은 LLVM `-O3`, Release 런타임, 예열 후 21회 조건으로 비교했다. `numeric_loop`와 `parser_scan` 출력·체크섬이 일치하고 실행 시간, 실제 백엔드, 재현 명령을 기록했다. [비교 결과](../reports/release-validation/0.1.2-w4-checked-integer-arithmetic.md#동일-cpu의-기준선과-실제-구현-비교) · [측정 스크립트](../../tests/benchmarks/cpu/measure_checked_i64_llvm.py)
- 후속 GPU 정수 실행 및 SIMD 정수 합 최적화는 검사 의미론과 중간 결과 오버플로 순서를 보존해야 하므로 [기술 부채](technical-debt.md)에 분리했다.

### 0.1.2-w5 — 릴리스 후보 검증과 배포

[0.1.2 릴리스 게이트](../reports/release-validation/v0.1.2-release-gate.md)에 후보 검증 및 배포 판정을 기록한다.

- [x] COR-1~COR-6의 테스트 근거를 모아 0.1.1의 통과 픽스처, 공개 예제, 데모를 비교했다. [CHANGELOG](../../CHANGELOG.md)에 의도한 변경을 기록하고, 제품 버전, 명세, VS Code 확장과 설치 문서를 맞췄다.
- [x] 태그할 커밋에서 CI와 문서 검사, `python tools/package-release.py <타깃> --smoke`를 실행하고 `docs/reports/release-validation/v0.1.2-release-gate.md`에 판정과 근거를 남긴다. 공통 기준을 통과한 커밋으로 배포한 뒤 플랫폼별 아카이브와 체크섬, VS Code 확장을 확인한다. [릴리스 워크플로](../../.github/workflows/release.yml)
  - 태그 커밋의 [CI](https://github.com/avocet-lang/avocet/actions/runs/50284237237)와 [Release](https://github.com/avocet-lang/avocet/actions/runs/50284383343)가 통과했다. 스모크는 Windows·Linux x86-64·macOS에서 실행했다. ARM64·RISC-V 아카이브는 교차 빌드라 `release.yml`이 실행하지 않는다.

## Acceptance Criteria

- [개선 계획](milestone-0.1.md)의 COR-1~COR-6 완료 조건마다 통과한 테스트 또는 측정 결과를 릴리스 게이트 보고서에 연결한다.
- `python tools/check-docs.py`와 [공통 릴리스 기준](../quality/release-criteria.md)을 모두 통과한다. 필수 검증이 남으면 다음 주에 이어서 검증한 뒤 배포한다.

## Status

완료했다. `v0.1.2`를 2026-12-18에 배포했다. 버전별로 착수 주를 `w1`부터 세며, 0.1.2는 `0.1.2-w1`부터 `0.1.2-w5`까지 5주로 계획한다. 착수일과 범위는 [마일스톤](milestone-0.1.md)에서 확정한다.
