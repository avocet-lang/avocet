# Hotfix: 직접 import하지 않은 모듈의 레코드 invariant 검사 누락

상태: `complete` | 담당: `미정` | 작성일: `2026-12-26`

## 문제

### 현재 동작

함수 반환값처럼 간접적으로 얻은 다른 모듈의 레코드는, 그 레코드를 정의한 모듈을 직접 `use`하지 않은 모듈에서 필드를 바꾸면 `invariant`를 검사하지 않는다. `check`도 알리지 않는다.

### 기대 동작

레코드를 바꾸는 모듈이 정의 모듈을 `use`했는지와 관계없이 `E3014`로 중단한다.

### 재현

```avocet
// lib.avo
pub struct Acc {
    pub v: i64
    invariant v < 42
}

// mid.avo
use lib
pub fn make() -> lib.Acc { return lib.Acc { v: 1 } }

// main.avo
use mid
pub fn main() {
    let mut a = mid.make()
    a.v = 500
    println(a.v)
}
```

수정 전 `avocet run`과 `avocet run --release`는 `500`을 출력하고, 같은 대입을 하는 `avocet test`도 통과했다. `main.avo`에 `use lib`가 있고 `lib.Acc`를 직접 만들면 `E3014`로 중단했다. (Windows x86-64)

## 영향과 원인

- **영향받는 타깃:** JIT, Debug, LLVM Release, WASM(`wasm32-wasip2`, 교차 모듈 호출 지원 이후 동일 경로로 도달), MCP·LSP 증분 검사 및 테스트 실행.
- **원인 판단:**
  1. CLI의 [`WorkspaceModule::lower`](../../../crates/avocet-cli/src/workspace_modules.rs)와 MCP·LSP의 [`import_registry`](../../../crates/avocet-mcp/src/db.rs)가 직접 `use`한 모듈의 export만 `ModuleRegistry`에 등록했다. 그 결과 HIR의 `lookup_struct_info`·`lookup_enum_shape`·`lookup_trait_methods`가 전이 타입을 찾지 못해, 전이 레코드의 필드 접근이 진단 없이 `Ty::Error`로 떨어졌다.
  2. HIR의 [`imported_types`](../../../crates/avocet-hir/src/lower.rs)와 메서드·트레이트 구현 수집도 직접 `use`한 모듈만 순회해 `HirProgram.imported_structs`·`imported_enums`에 전이 의존 타입이 빠졌다.
  3. MIR의 [`cfg_builder.rs`](../../../crates/avocet-mir/src/cfg_builder.rs)(`struct_for_ty`·`invariants_for_ty`·JSON·메서드·열거형 매치), [`perceus.rs`](../../../crates/avocet-mir/src/perceus.rs), [`uniqueness.rs`](../../../crates/avocet-mir/src/uniqueness.rs), [`escape.rs`](../../../crates/avocet-mir/src/escape.rs), [`monomorph.rs`](../../../crates/avocet-mir/src/monomorph.rs), [`value_eq_glue.rs`](../../../crates/avocet-mir/src/value_eq_glue.rs)는 모두 `imported_structs`·`imported_enums`에서 외래 타입 정의를 찾으므로, 전이 타입이 빠지면 `invariant` 검사와 관련 하강이 함께 누락되었다.
  4. MCP의 `tool_run_tests`는 `module_closure`보다 먼저 `check_virtual_file`을 호출했고, LSP의 `collect_modules`는 형제 모듈의 `VirtualImport.deps`를 연결하지 않아 디스크·형제 경로에서 전이 의존성이 누락될 수 있었다.
- 구현 결함이다.

## 범위

### 포함

- 간접적으로 도달한 레코드의 `invariant`(필드 대입, 복합 대입, `mut` 인자, 중첩 필드 대입, 제네릭 함수 진입·종료)와 같은 원인으로 정의를 찾지 못하는 다른 하강(필드 타입 검사, 힙 필드 RC/COW, 메서드·트레이트 구현, 구조적 동등 비교, JSON 인코딩).
- 직접 `use`하지 않은 모듈 경로(`lib.Acc` 등)와 미선언 패키지 의존성(`use shared`)은 계속 `E4002`로 거부.

### 제외

- `invariant`의 의미 변경.

## 관련 계약과 설계

- 명세: [영문](../../spec/avocet-spec.md)·[한국어](../../spec/avocet-spec.ko.md)의 계약 절
- 관련 완료 작업: [가져온 구조체의 `invariant` 검사 누락](2026-12-25-imported-struct-invariant.md)

## 수정 계획

1. [x] `imported_structs`에 전이 의존 타입이 필요한 다른 하강도 조사한다.
2. [x] 정의 전달을 고치고 두 단계 이상 떨어진 모듈의 회귀 테스트를 추가한다.
3. [x] MCP 증분 경로에서도 같은 결과인지 확인한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 재현 사례 및 2·3단계 변형 | `cargo test -p avocet-cli --test remediation_r3_modules_e2e` (24개) | JIT(엄격 할당 감사), Debug, 실제 LLVM Release 모두 `E3014`, 주/보조 진단 위치 일치, 3단계 패키지 증분 재빌드 포함 | 통과 |
| WASM 교차 모듈 재현 | `cargo test -p avocet-cli --test wasm_cross_module_e2e` (10개) | `wasm32-wasip2` 빌드·실행에서 `E3014` | 통과 |
| MCP 증분·디스크 경로 | `cargo test -p avocet-mcp --test mcp_sibling_modules_tests --test mcp_self_healing_tests` (16개) | 파일 순서 무관, `lib.avo`만 수정 시 Salsa 무효화·복구, 디스크 직접 테스트 실행 모두 `E3014` | 통과 |
| HIR·MIR 회귀 | `cargo test -p avocet-hir -p avocet-mir` | 모두 통과 | 통과 |
| 포맷·정적 검사 | `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings` | 경고·오류 0건 | 통과 |
| 문서 검사 | `python tools/check-docs.py` | 문제 0건 | 통과 |

## 위험과 복구

- 회귀 가능성이 있는 영역: `ModuleExport`·`ModuleRegistry` 전달, HIR/MIR의 외래 타입·메서드·트레이트 조회, MCP·LSP Salsa 의존성 그래프.
- 실패 시 복구: 해당 변경을 되돌린다. 확인되지 않은 우회책을 완료로 표시하지 않는다.

## 결과

### 적용한 수정

| 수정 | 위치 |
| --- | --- |
| `ModuleExport`에 정규화된 직접 `imports` 목록을 정렬·중복 제거해 기록한다. | [`modules.rs`](../../../crates/avocet-hir/src/modules.rs) |
| HIR이 `reachable_exports`로 직접·전이 모듈을 너비 우선 순회해 `imported_structs`·`imported_enums`·메서드·트레이트 구현을 수집한다(`import_aliases`는 직접 `use`만 유지). | [`lower.rs`](../../../crates/avocet-hir/src/lower.rs) |
| CLI 작업 공간·형제 모듈 하강이 `export.imports`를 따라 전이 모듈 export를 `ModuleRegistry`에 등록한다. | [`workspace_modules.rs`](../../../crates/avocet-cli/src/workspace_modules.rs) |
| MCP·LSP의 `import_registry`가 `VirtualDeps`의 전이 import를 순환 방지 집합과 함께 순회해 등록하고, `tool_run_tests`·`module_closure`·LSP `collect_modules`가 전이 형제 의존성을 먼저 연결·갱신한다. | [`db.rs`](../../../crates/avocet-mcp/src/db.rs), [`server.rs`](../../../crates/avocet-mcp/src/server.rs), [`server.rs`](../../../crates/avocet-lsp/src/server.rs) |

### 조사 및 테스트 요약

- `imported_structs`·`imported_enums`와 `ModuleRegistry`를 공유하는 다른 하강(필드 타입 검사, 힙 필드 Perceus RC·COW `MakeUnique`·탈출 분석, 메서드 호출, 구조적 동등 비교 `==`/`!=`, `std.json.encode`, 열거형 패턴 매치)도 전이 타입 정의 누락의 영향을 받았고 같은 수정으로 해소되었다.
- 회귀 테스트를 [`packages_modules_and_imported_invariants_e2e.rs`](../../../crates/avocet-cli/tests/packages_modules_and_imported_invariants_e2e.rs)(7개: 필드 대입·복합 대입·`mut` 인자·3단계 중첩 필드·제네릭 진입/종료 MIR·전이 하강 종합 및 미임포트 `E4002` 격리·3단계 패키지 증분 변경), [`wasm_cross_module_e2e.rs`](../../../crates/avocet-cli/tests/wasm_cross_module_e2e.rs)(1개), [`mcp_sibling_modules_tests.rs`](../../../crates/avocet-mcp/tests/mcp_sibling_modules_tests.rs)(1개: 파일 순서 무관, `lib.avo` 단독 편집 증분 재검증, 디스크 직접 실행)에 추가했다.
