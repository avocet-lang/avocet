# Hotfix: 네이티브 맵의 미지원 값

상태: `completed` | 담당: `Avocet` | 작성일: `2026-12-26` | 완료일: `2026-12-28`

## 문제

### 현재 동작과 근거

다음은 기존 백로그에서 옮긴 기록이다. 과거 결과와 제안이며 이번에 재현하거나 승인한 결과는 아니다. 묶인 원본 항목은 관련 이슈의 맥락을 보존하기 위해 그대로 둔다.

- 네이티브 맵의 잔여 미지원 형태(`fn(u64) -> ()` 등). 일반 저장 가능 값(`Duration`, `i64?`, `Duration?`, 옵션 enum, `Result`, `Id<T>?` 등)은 `0.1.5` LANG-7에서, `[{i64: str}]`은 `0.1.6-w3`에서, `Id<T>`를 담은 enum은 `0.1.6-w5`에서 지원 완료했다.

### 기대 동작

이 계획의 대상은 **네이티브 맵의 미지원 값**이다. 실제 미지원 타입을 열거하고 소유권·저장 계약과 지원 또는 정확한 진단을 검증한다.

### 재현

Windows x64에서 `cargo build -p avocet-cli --offline`로 현재 작업 트리를 빌드했다. 타입별 프로그램은 빈 맵에서 시작해 삽입, 인자·반환 전달, COW 교체, `[]`·`get`, 순회, `remove`, 없는 키의 `get`·`remove`를 검사했다. 성공한 프로그램은 `42`를 출력했다. Release는 `build --release --verbose`로 빌드 후 실행했고 LLVM 선택 요약을 확인했다. WASM은 `AVOCET_WASM_HEAP_STATS=1`로 빌드해 Wasmtime으로 실행했다.

| 맵 값 또는 연산 | 수정 전 JIT / Debug / 엄격 Release | 수정 전 WASM |
| --- | --- | --- |
| `fn(u64) -> ()`, `u64::MAX`, 리스트·문자열 캡처 | 지원 | 지원 |
| `Result<[(fn(u64) -> ())?], str>?` | 지원 | 지원 |
| `()`, `(i64, str)`, `{i64: str}`, `[{i64: str}]`, `[[(i64, str)]]` | 지원 | 지원 |
| `Result<(str?)?, str>?`, `time.Duration`, `time.Duration?`, `time.Instant` | 지원 | 지원. `Instant`는 WASI 컴포넌트에서 실행 |
| `Id<i64>?`, `Result<Id<i64>, str>`, ID payload가 있는 enum, `Pool<i64>` | 지원 | 지원 |
| `ffi.Ptr<i64>?`의 `none` | 지원 | 지원 |
| C 헤더에서 투영한 `fd.Big` 값 | 수정 후 지원 확인 | 수정 후 지원 확인 |
| `py.Object`, `PyError`, `db.Pool`, `tensor.Tensor<i64>` | 실제 값 저장·조회·해제 지원 | 런타임 자원 미지원 |
| `net.Listener` | 수정 후 루프백에서 실제 값 지원 확인 | 수정 후 저장 위치의 `E4017` 확인 |
| `TaskHandle<i64>`, `TaskScope` | `E2044` | `E2044` |
| 중첩 `ffi.View<i64>`, 중첩 `ffi.PinGuard<i64>` | `E6010` | `E6010` |
| `fn({u8: i64}) -> ()` | `E4017` | `check`는 함수 머리에 `E4017`, `build`는 위치 없는 오류 |
| `fn(Carrier) -> ()`, `fn() -> Carrier`에 미지원 키가 있는 레코드·enum | `check`·JIT·엄격 Release에서 빈 맵을 받아들임. Debug는 같은 판정 경로를 사용하며 수정 전 별도 실행은 미확인 | 빈 맵을 받아들임 |
| `values()` | `E4008` | `E4008` |

`fn(u64) -> ()`는 [이전 u64 함수 값 hotfix](2026-12-26-u64-function-values.md) 이후 정상이며, 이번 수정 전에도 네 경로에서 최대값을 인자로 전달해 호출했다. `time.Instant`의 core 모듈은 WASI 시계 import 때문에 단독 실행에 실패했고, 같은 빌드의 `.component.wasm`은 `42`를 출력했다. C 레코드 테스트는 헤더의 배치와 값 필드만 사용했다.

## 영향과 원인

공통 호출 규약의 형태 검사는 이름 있는 타입의 타입 인자만 확인했다. 구체 레코드 필드와 enum payload 속 금지된 맵 키는 함수 값의 해제 계획으로 전파되지 않았다. WASM의 소스 진단은 클로저 생성·호출을 검사했으므로, 빈 맵이나 외부 자원이 들어간 저장 타입이 하강 단계에 도달할 수 있었다.

구체 매개변수와 반환 타입을 기존 `ReleasePlan`의 검증 의존성으로 방문한다. 이 방식은 제네릭 대입, 재귀 재사용 및 탐색 한도를 그대로 적용한다. 별도 타입 열거와 별도 descriptor 규약은 공통 소유권 판정과 어긋날 수 있어 채택하지 않았다. WASM은 같은 계획을 소스 진단에서도 소비한다. 성공 기준은 지원 프로그램의 네 경로 출력과 해제가 일치하고, 저장할 수 없는 타입은 적용 대상 명령에서 해당 위치와 구조적 사유를 보고하는 것이다.

## 범위

함수 값의 저장 판정과 관련 타깃 진단을 다룬다. 기존 언어 의미론, 맵 키 타입과 `ValueDescriptorV1` ABI를 적용했다.

## 관련 계약과 설계

- [영문 명세](../../spec/avocet-spec.md) · [한국어 명세](../../spec/avocet-spec.ko.md) · [RFC-0008](../../rfcs/0008-generic-map-value-storage.md) · [ADR-0025](../../adr/0025-unified-value-storage-and-release.md)
- [범용 Map 값 저장](../../design/memory/generic-map-value-storage.md) · [공통 해제 계획](../../design/memory/release-plan.md) · [함수 값과 클로저](../../design/codegen/function-values.md) · [백엔드 일치 기준](../../quality/backend-parity.md)

## 수정 계획

1. [x] 현재 작업 트리에서 값 타입별 재현과 타깃 간 차이를 확인했다.
2. [x] 공통 해제 계획에 시그니처의 구체 타입을 포함하는 설계를 구현 전에 기록했다.
3. [x] 네이티브와 WASM의 판정 및 소스 진단을 보강하고 독립 회귀 테스트를 추가했다.
4. [x] 새 테스트와 정적 검사를 실행하고 결과를 기록했다.
5. [x] 관련 범위의 기존 회귀를 실행한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 수정 전후 재현 | `cargo build -p avocet-cli --offline` 후 `avocet check`, `avocet run`, `avocet build -o <exe>`, `avocet build --release --verbose -o <exe>`, `avocet check/build --target=wasm32-wasip2`, 빌드 산출물 실행 | 위 지원표와 소스 진단 확인 | 정상 프로그램은 `42`. 네이티브가 받아들이던 레코드·enum 속 미지원 키는 이제 `E4017`. WASM의 `check`·`build`도 위치와 사유 일치 |
| 신규 종단 간 테스트 | `cargo test --offline -p avocet-cli --test collections_native_map_values_e2e -- --nocapture` | 정상·경계·진단과 소유권 | Windows x64에서 6/6 통과, 전체 테스트 실행 10.93초 |
| 엄격 LLVM과 WASM 직접 실행 | `avocet build --release --verbose`, `AVOCET_WASM_HEAP_STATS=1`로 WASM 빌드 후 `wasmtime run -C cache=n <core.wasm>` | 출력 일치, LLVM 전체 하강, WASM 잔류 할당 0 | LLVM 일반 16/16 함수, Python 4/4 함수. 네 경로 일반 출력 `182`. WASM 할당 1230, 해제 1230, 재사용 129, 잔류 0바이트 |
| 정적 검사 | `cargo fmt --all --check`, `cargo clippy --offline -p avocet-cli -p avocet-codegen-mlir -p avocet-mir --all-targets -- -D warnings` | 두 명령 성공 | 통과 |
| 문서 검사 | `python tools/check-docs.py` | 문제 0건 | Markdown 385개 검사, 문제 0건 |
| 기존 회귀 | 기존 CLI·MIR·백엔드 테스트, workspace nextest, `tools/run-local-tests.py` | 후속 일괄 검증 | 관련 범위 통과. [회귀 검증](../../reports/release-validation/0.1.8-hotfix-regression.md) |

Windows `x86_64-pc-windows-msvc`, clang 23.1.7, Wasmtime 51.0.2에서 검증했다. Cargo 병렬 작업은 `CARGO_BUILD_JOBS=6`으로 제한했다. 새 테스트 실행 때 `AVOCET_TEST_REQUIRE_LLVM=1`, `AVOCET_REQUIRE_WASMTIME=1`, `AVOCET_TEST_REQUIRE_PYTHON=1`을 설정했다. Release는 Cranelift 전환 옵션을 주지 않았다. 초기 새 테스트는 테스트 소스의 람다 반환·동등 비교 문법과 진단 JSON 필드 이름 때문에 실패했다. 테스트를 고쳐 재실행했다.

최소 재현은 다음과 같다. 이를 `map.avo`로 저장해 수정 전후의 `avocet check map.avo`, `avocet run map.avo`, `avocet build --release map.avo`, `avocet build --target=wasm32-wasip2 map.avo`를 비교할 수 있다. 수정 전에는 빈 맵이 허용됐고 수정 후에는 `let m` 위치에서 `u8: unsupported Map key type`이 보고된다.

```avocet
struct Carrier { bad: {u8: i64} }

pub fn main() {
    let m: {i64: fn(Carrier) -> ()} = {:}
    println(m.len)
}
```

## 결과

- [MIR 저장 계획](../../../crates/avocet-mir/src/release_plan.rs)은 함수 시그니처를 구체화한 뒤 레코드, enum, 중첩 컬렉션까지 검증한다. 함수 값은 기존 클로저 해제 함수를 사용한다.
- [WASM 소스 진단](../../../crates/avocet-mir/src/codegen_support.rs)은 저장 지점을 확인한다. [WASM 해제 테이블](../../../crates/avocet-codegen-mlir/src/wasm_runtime.rs)은 계획에 이미 있는 Pool 원소 노드를 재사용한다.
- [새 종단 간 테스트](../../../crates/avocet-cli/tests/collections_native_map_values_e2e.rs)는 빈 맵, 삽입·교체·찾기·삭제, COW 중 순회, 인자·반환, 없는 키의 `E3099`, 중첩 저장 금지와 타깃 진단을 비교한다. JIT 엄격 감사에서 누수·이중 해제가 없고 WASM 코어 실행에서 할당과 해제 수가 일치한다. Python 객체 3개의 소멸자는 JIT·Debug·LLVM Release에서 각각 정확히 한 번 호출됐다.
- 검증한 타입에서 같은 원인의 미수정 네이티브 경로는 발견하지 못했다. 스코프에 묶인 타입, 미지원 키를 포함한 호출 규약, WASM 런타임 자원 및 WIT 제한은 적용되는 위치에서 거부된다. 다른 네이티브 플랫폼과 네이티브 AOT의 전체 ASan·LSan 검증은 미실행이다.
- `values()`는 네 경로에서 `E4008`이다. 새 메서드로 추가하려면 반환 형태, 소유권 및 순회 순서 계약을 먼저 결정해야 한다. 외부 비널 C 포인터, DB 연결·트랜잭션 및 TCP 스트림의 실제 자원 수명은 이번에 따로 실행 검증하지 않았다.
