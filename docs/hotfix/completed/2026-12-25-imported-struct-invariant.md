# Hotfix: 다른 모듈의 구조체를 리터럴로 만들 때 `invariant` 검사 누락

상태: `complete` | 담당: `미정` | 작성일: `2026-12-25`

## 문제

### 현재 동작

다른 모듈이나 패키지에서 가져온 구조체를 `lib.Plain { ... }` 리터럴로 만들면 `invariant`를 어겨도 프로그램이 계속 실행된다. `check`도 이를 알리지 않는다.

### 기대 동작

어느 모듈에서 만들든 생성 직후 `invariant`를 검사하고, 위반하면 `E3014`로 중단한다. 진단은 위반한 리터럴의 위치를 가리킨다.

### 재현

```avocet
// lib.avo
pub struct Plain {
    pub n: i64
    invariant n >= 0
}
```

```avocet
// main.avo
use lib

fn main() {
    let c = lib.Plain { n: 0 - 1 }
    println(c.n)
}
```

`avocet run main.avo`는 `-1`을 출력하고 종료 코드 0으로 끝난다. 같은 구조체를 `main.avo`에 선언하면 `E3014`와 종료 코드 101로 끝난다.

Windows x64의 0.1.6 개발 빌드로 확인한 결과다. `run`의 Debug와 Release 결과는 모든 행에서 같았다.

| 다른 모듈 구조체의 사용 | 결과 | 판정 |
| --- | --- | --- |
| 리터럴 생성 | `-1` 출력, 종료 코드 0 | **결함** |
| 제네릭 구조체 리터럴 | `-1` 출력, 종료 코드 0 | **결함** |
| 생략한 필드의 기본값이 `invariant`를 어김 | `-1` 출력, 종료 코드 0 | **결함** |
| 리스트 원소로 쓴 리터럴 | `-1` 출력, 종료 코드 0 | **결함** |
| 직접 대입(`c.n = 0 - 5`), 복합 대입, 제네릭 구조체의 대입 | `E3014` | 정상 |
| 정의 모듈의 생성 함수 호출(제네릭 포함) | `E3014` | 정상 |
| `json.decode<lib.Plain>` | `E3014` | 정상 |
| MCP·LSP의 테스트 실행에서 리터럴 생성과 직접 대입(구현 중 발견) | 테스트 통과 | **결함** |

작업 공간의 다른 패키지, 같은 패키지의 다른 모듈, 매니페스트 없는 단일 파일의 형제 모듈에서 모두 재현된다. JIT(`avocet test`)도 같으며, 배포용 0.1.6 Windows 패키지의 `avocet test`에서도 재현된다.

## 영향과 원인

- **영향받는 사용자·기능·타깃:** `invariant`가 있는 공개 구조체를 다른 모듈에서 리터럴로 만드는 프로그램. Cranelift JIT, Debug, LLVM Release에 공통이다. 오류 없이 잘못된 값이 만들어지고, 이후 코드는 `invariant`가 성립한다고 믿는다.
- **원인 판단:** CFG MIR을 만들 때 리터럴의 구조체 정의를 `struct_id`가 있을 때만 찾는다. 가져온 구조체의 리터럴에는 `struct_id`가 없으므로 정의를 찾지 못하고 검사 명령을 만들지 않는다.
- **근거:**
  - HIR의 [`check_struct_lit`](../../../crates/avocet-hir/src/lower.rs)은 가져온 구조체의 `struct_id`를 `None`으로 둔다.
  - [`cfg_builder.rs`](../../../crates/avocet-mir/src/cfg_builder.rs)의 `StructLit` 하강은 `struct_id.and_then(...)` 안에서만 정의를 찾는다. 직접 대입과 JSON 디코딩은 타입 이름으로 찾는 `struct_for_ty`를 바로 쓰므로 정상이다.
  - `check --dump-mir`에서 같은 모듈의 리터럴에는 `check_invariant[Plain@construct]`가 있고, 가져온 구조체의 리터럴에는 없다.
- **구현 중 찾은 두 번째 원인:** MCP와 LSP는 가져온 모듈을 [`modules.rs`](../../../crates/avocet-hir/src/modules.rs)의 `strip_spans`를 거친 export로 본다. 이 함수가 구조체의 `invariant`를 지워, 정의를 찾아도 검사할 조건이 없었다. CLI는 이 함수를 거치지 않는다.
- **함께 확인한 진단 결함:** 직접 대입은 `E3014`를 내지만, JIT 진단의 보조 위치 `invariant defined here`가 정의한 `lib.avo`가 아니라 가져오는 파일의 관련 없는 줄을 가리킨다. 정의 모듈의 span을 가져오는 파일의 소스로 해석한 결과다. 주 위치는 대입문을 정확히 가리킨다.
- **명세상 제한인지 구현 결함인지:** 구현 결함이다. [명세 5장](../../spec/avocet-spec.ko.md#5-계약contract-및-인라인-테스트)은 네이티브 실행에서 구조체 생성과 직접 필드 대입을 모두 검사한다고 정하며 모듈에 따른 예외가 없다.
- **시작 시점:** 현재의 조건은 커밋 `87d339a`(2026-12-10)에서 들어왔고 `v0.1.0-beta.4` 이후 태그에 포함된다. 그 이전 동작과 0.1.0~0.1.5 패키지의 실행 결과는 확인하지 않았다.

## 범위

### 포함

- 가져온 구조체 리터럴의 생성 직후 `invariant` 검사
- JIT, Debug, 실제 LLVM Release의 결과와 진단 일치
- 가져온 구조체의 생성과 대입에서 잘못된 `invariant` 정의 위치를 보고하는 진단 수정
- MCP와 LSP의 테스트 실행에서 같은 검사
- 모듈, 패키지, 형제 모듈 경로의 회귀 테스트

### 제외

- **WASM의 `invariant` 미검사.** `wasm32-wasip2`는 같은 모듈의 생성과 직접 대입에서도 `invariant`를 검사하지 않고 실행된다. [타깃 지원표](../../reference/target-support.md)는 `invariant`가 있으면 빌드에 실패한다고 적고 있어 구현과 다르다. 원인과 해결 방법이 다르므로 별도 결함으로 다룬다.
- **함수 호출이나 전역 `const`를 쓰는 `invariant`.** 같은 모듈에서도 네이티브 코드 생성이 `E4017`로 거부하는 기존 제한이다. 검사가 조용히 빠지지 않으므로 유지한다.
- **비공개 필드의 접근 제한.** [RFC-0028](../../rfcs/0028-struct-field-visibility.md)이 다룬다. 이 결함은 필드가 모두 공개여도 발생하므로 RFC와 관계없이 고친다.

## 관련 계약과 설계

- **명세:** [계약과 인라인 테스트](../../spec/avocet-spec.ko.md#5-계약contract-및-인라인-테스트). 구현을 명세에 맞추는 수정이므로 변경하지 않는다.
- **설계:** [MIR 최적화 파이프라인](../../design/mir/optimization-pipeline.md), [Perceus](../../design/memory/perceus.md). `invariant` 하강을 설명하는 설계 문서는 찾지 못했다. 이번 수정은 기존 하강 규칙을 빠진 경로에 적용하므로 새 설계를 만들지 않는다.
- **기존 회귀 테스트:** [`memory_heap_value_release_e2e.rs`](../../../crates/avocet-cli/tests/memory_heap_value_release_e2e.rs), [`language_generic_records_and_native_programs_e2e.rs`](../../../crates/avocet-cli/tests/language_generic_records_and_native_programs_e2e.rs)는 한 파일 안의 생성과 대입을 검사한다. 모듈을 넘는 생성은 다루지 않는다.

## 수정 계획

1. [x] **실패하는 회귀 테스트를 먼저 추가한다.** 재현 표의 결함 네 가지를 JIT, Debug, LLVM Release에서 확인한다. 다중 모듈 테스트가 있는 [`packages_modules_and_imported_invariants_e2e.rs`](../../../crates/avocet-cli/tests/packages_modules_and_imported_invariants_e2e.rs)를 우선 검토한다.
2. [x] **정의 조회를 고친다.** `cfg_builder.rs`의 `StructLit` 하강에서 enum variant가 아닌 리터럴은 `struct_id`가 없어도 `struct_for_ty`로 정의를 찾게 한다. 같은 정의를 쓰는 상수 기본값 채우기는 가져온 구조체에서 필드를 중복해 만들지 않는지 확인한다.
3. [x] **진단 위치를 고친다.** 주 위치는 리터럴이나 대입문을 가리키게 한다. 보조 위치는 정의 모듈의 파일을 가리키게 하고, 그 파일을 알 수 없으면 잘못된 위치 대신 생략한다. 생성과 대입에 함께 적용한다.
4. [x] **`struct_id`에 의존하는 다른 검사를 조사한다.** [`mvs.rs`](../../../crates/avocet-mir/src/mvs.rs)의 `check_struct_lit_reference_escape`도 `struct_id`로 정의를 찾는다. 가져온 구조체에서 누락되거나 중복되는 진단이 있는지 확인하고, 있으면 별도 항목으로 기록한다.
5. [x] **캐시와 편집 도구를 확인한다.** 정의 모듈의 `invariant`만 바꿨을 때 가져오는 모듈이 다시 컴파일되는지 확인한다. LSP와 MCP가 쓰는 모듈 export는 [`modules.rs`](../../../crates/avocet-hir/src/modules.rs)에서 `invariant`를 비우므로, `check`와 진단이 달라지는지도 확인한다.
6. [x] `CHANGELOG`와 이 문서의 결과를 갱신한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 재현 사례 | `avocet run main.avo`, `avocet run --release main.avo` | 둘 다 `E3014`, 종료 코드 101 | 통과 |
| 결함 네 가지 | 추가한 회귀 테스트 | JIT, Debug, LLVM Release에서 `E3014`. Release는 대상 함수를 실제로 LLVM이 만들었음을 확인한다 | 통과. Release는 `--verbose`로 Cranelift 전환이 없음을 확인 |
| 모듈 경로 | 추가한 회귀 테스트 | 다른 모듈, 다른 패키지, 형제 모듈에서 모두 `E3014` | 통과(형제 모듈, 다른 패키지) |
| 유효한 값 | 추가한 회귀 테스트 | 경계값 `n = 0`과 기본값 생략이 기존 결과를 유지한다 | 통과 |
| 진단 위치 | JIT 진단 비교 | 생성과 대입에서 주 위치는 리터럴·대입문, 보조 위치는 정의 모듈의 `invariant`를 가리키거나 생략된다 | 통과 |
| 메모리 | `AVOCET_STRICT_ALLOC_AUDIT`를 켠 힙 필드 구조체 테스트 | 유효한 값에서 누수가 없다 | 통과. JIT는 엄격한 할당 감사, Debug와 Release는 200만 번 생성한 뒤 최대 메모리 5.7MB로 확인 |
| 증분 빌드 | 정의 모듈의 `invariant`만 바꾼 뒤 재빌드 | Debug와 Release 모두 새 조건을 적용한다 | 통과 |
| 관련 회귀 | `cargo nextest run -p avocet-hir -p avocet-mir -p avocet-codegen-cranelift -p avocet-codegen-mlir -p avocet-cli` | 모두 통과 | 784개 중 781개 통과. 나머지 3개는 [회귀 테스트 결과](#회귀-테스트-결과) 참고 |
| 포맷·정적 검사 | `cargo fmt --check`, `cargo clippy --workspace --all-targets` | 문제 없음 | 통과 |
| 문서 검사 | `python tools/check-docs.py` | 문제 0건 | 통과 |

## 위험과 복구

- **회귀 가능성이 있는 영역:** 가져온 구조체 리터럴의 모든 하강이 바뀐다. 기본값 채우기, FBIP 재사용, 스택 승격과 LLVM 선택 여부를 함께 확인한다. 반복문에서 많이 만드는 구조체에는 검사 비용이 추가된다.
- **호환성:** `invariant`를 어긴 채 실행되던 프로그램은 `E3014`로 중단된다. 명세에 맞는 동작이며 `CHANGELOG`에 적는다.
- **복구:** 데이터 형식이나 ABI를 바꾸지 않으므로 수정 커밋을 되돌리면 이전 동작으로 돌아간다.
- **수정 전 우회 방법:** 정의 모듈에 생성 함수를 두고 다른 모듈에서는 그 함수로 값을 만든다.

## 결과

### 적용한 수정

| 수정 | 위치 |
| --- | --- |
| enum variant가 아닌 리터럴은 `struct_id`가 없어도 타입 이름으로 정의를 찾아 `invariant` 검사를 만든다. | [`cfg_builder.rs`](../../../crates/avocet-mir/src/cfg_builder.rs) |
| 모듈 export가 `invariant`를 위치와 함께 유지한다. MCP와 LSP의 테스트 실행도 가져온 구조체를 검사한다. | [`modules.rs`](../../../crates/avocet-hir/src/modules.rs) |
| JIT의 `E3014` 보조 위치를 구조체를 정의한 모듈의 파일로 해석한다. 그 모듈을 알 수 없으면 보조 위치를 생략한다. | [`runtime.rs`](../../../crates/avocet-codegen-cranelift/src/runtime.rs), [`patches.rs`](../../../crates/avocet-diag/src/patches.rs) |

회귀 테스트는 [`packages_modules_and_imported_invariants_e2e.rs`](../../../crates/avocet-cli/tests/packages_modules_and_imported_invariants_e2e.rs)에 8개, [`mcp_sibling_modules_tests.rs`](../../../crates/avocet-mcp/tests/mcp_sibling_modules_tests.rs)에 1개다. 리터럴, 진단 위치, 패키지, MCP 테스트는 수정 전에 실패했다. 유효한 값의 테스트는 수정 전에도 통과했다.

### 조사 결과

- **기본값:** 가져온 구조체에서 생략한 필드는 HIR이 정의 모듈의 기본값 함수 호출로 이미 채운다. MIR이 필드를 중복해 만들지 않는다.
- **제네릭 함수:** `lib`의 제네릭 함수가 세 번째 모듈의 구조체를 리터럴로 만들고 `main`이 그 함수를 부르는 경우도 JIT, Debug, Release에서 `E3014`를 낸다. 수동으로 확인했다.
- **`check_struct_lit_reference_escape`:** `struct_id`는 필드 선언이 이미 오류인지 판별해 같은 진단을 줄이는 데만 쓴다. 가져온 구조체에서 검사가 빠지지는 않는다. 정의 모듈에 이미 오류가 있을 때 진단이 하나 더 나올 수 있다. 코드를 읽어 판단했고 실행으로 확인하지 않았다.
- **지원하지 않는 조건:** 함수 호출을 쓰는 `invariant`가 있는 구조체는 가져온 리터럴도 `check`, `run`, MCP에서 `E4017`이다. 같은 모듈의 리터럴과 결과가 같다.
- **증분 검사:** export가 `invariant`의 위치를 담으므로, `invariant`보다 앞부분을 편집해 위치가 밀리면 MCP와 LSP가 가져오는 모듈을 다시 검사한다. `invariant`가 없는 모듈은 영향이 없다.

### 회귀 테스트 결과

Windows x64에서 관련 크레이트의 테스트 784개를 실행했다. 통과하지 못한 3개는 모두 가져온 구조체를 쓰지 않는다.

| 테스트 | 결과 | 확인 |
| --- | --- | --- |
| `cranelift_equality_functions_only_borrow` | 실패 | 기존 실패다. 수정 전 커밋 `cbebde2`에서도 같은 위치에서 실패한다. |
| `random_map_operations_match_between_cranelift_debug_and_actual_llvm_release` | 60초 제한 초과 | 제한 없이 실행하면 통과한다. |
| `o2_missing_map_key_traps_across_representative_categories_and_backends` | 60초 제한 초과 | 제한 없이 실행하면 통과한다. |

시간을 초과한 두 테스트는 제한 없이 한 번씩 실행했을 때 41~49초가 걸렸다. 수정 전 커밋은 약 41초였다. 한 번만 측정했으므로 이 차이로 성능을 판단하지 않는다.

### 남은 항목

- WASM의 `invariant` 미검사는 범위 밖이며 고치지 않았다.
- LSP의 테스트 실행은 MCP와 같은 export와 JIT 경로를 쓰지만 별도 테스트를 추가하지 않았다.
- 검사가 추가된 반복문의 실행 시간은 측정하지 않았다. 비용은 같은 모듈의 리터럴이 이미 내던 검사와 같다.
