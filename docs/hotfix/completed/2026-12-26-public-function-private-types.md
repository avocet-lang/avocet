# Hotfix: 공개 함수 시그니처의 비공개 타입

상태: `complete` | 담당: `Claude` | 작성일: `2026-12-26`

## 문제

### 현재 동작

비공개 구조체를 매개변수로 쓰는 공개 함수가 네이티브에서는 통과했다. WASM은 WIT에 타입이 없다는 내부 오류를 여러 줄의 `E4017`로 보고했다.

### 기대 동작

`pub`은 백엔드 공통 공개 API 계약이므로 공개 함수 시그니처의 비공개 타입을 공통 프런트엔드에서 거부한다. 타깃이나 실행 경로에 따라 결과가 달라지지 않는다.

### 재현

```avocet
struct P { n: i64 }
pub fn get(p: P) -> i64 { return p.n }
pub fn main() {}
```

수정 전 결과는 커밋 `e67eee6`의 소스로 Windows x86-64에서 확인했다.

| 명령 | 수정 전 | 수정 후 |
| --- | --- | --- |
| `avocet check`, `build`, `run` | 통과 | `E4028` 1건(2행 15열) |
| `avocet check --target wasm32-wasip2` | 1행 1열의 `E4017` 여러 건(``name `p` is not defined`` 등) | 같음 |
| `avocet build --target wasm32-wasip2` | 하강 실패와 WIT 오류 | 같음 |

## 영향과 원인

- 영향: 비공개 타입을 쓰던 공개 함수가 이제 거부된다. 저장소의 `.avo` 파일에서는 예제 3개와 실패 픽스처 1개가 해당했다.
- 원인: 프런트엔드가 시그니처의 타입 가시성을 검사하지 않고 WIT 생성까지 넘겼다. [`wit.rs`](../../../crates/avocet-codegen-mlir/src/wit.rs)는 공개 타입만 정의하므로 이름이 비었다.

## 범위

### 포함

- `pub fn`, `pub` 메서드, `pub trait` 메서드의 매개변수와 반환 타입. 리스트·맵·튜플·옵션·`Result`·함수 타입·타입 인자 안의 타입을 포함한다.

### 제외

- 공개 타입의 필드와 enum payload, `pub fn`의 비공개 트레이트 제한. [백로그](../../roadmap/backlog.md#검토-필요)에 결정 항목으로 남겼다.
- `pub extern fn`. 타입을 해석하지 않는 문서용 메타데이터다.

## 관련 계약과 설계

- 명세: [영문](../../spec/avocet-spec.md)·[한국어](../../spec/avocet-spec.ko.md#패키지-모듈과-공개-범위)
- 설계: [컴파일러 단계](../../architecture/compiler.md)
- 진단: [`E4028`](../../reference/diagnostics.md)

## 수정 계획

1. [x] 재현하고 이름 해석과 WIT 내보내기의 공개 규칙을 확인한다. 다른 모듈의 비공개 타입은 이미 `E4011`이므로 같은 모듈의 타입만 검사하면 된다.
2. [x] 적용 범위를 두 명세에 적는다. 대상 타입이 비공개인 `impl`은 다른 모듈이 호출할 수 없어 제외한다.
3. [x] HIR 하강에 [검사](../../../crates/avocet-hir/src/lower/public_api.rs)를 넣는다. 한 시그니처에서 같은 타입은 한 번만 보고하고, 타입을 공개하는 수정과 `pub`을 빼는 수정을 함께 제안한다. 둘 다 공개 API를 바꾸므로 자동 적용하지 않는다.
4. [x] 회귀 테스트를 추가하고 걸리는 예제와 테스트의 타입을 `pub`으로 바꾼다.

접근 위반용 `E4011` 대신 새 코드를 쓴다. 고칠 곳이 사용하는 쪽이 아니라 선언이기 때문이다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 원본 사례와 경로 | `cargo nextest run -p avocet-cli --test private_signature_e2e` | `check`·`build`·`run`·`test`의 네이티브·Release·WASM에서 같은 위치의 오류 1건, AI-JSON 위치, 고친 프로그램의 JIT·Debug·Release 실행과 WASM `check` | 2개 통과 |
| 타입과 가시성 | `cargo nextest run -p avocet-hir -p avocet-diag -p avocet-lsp` | 중첩 타입 12종, 메서드·트레이트, 타입 매개변수, 모듈 경계, 연쇄 진단 없음, 두 수정안 적용, LSP 진단과 빠른 수정 | 84개 통과 |
| MCP와 백엔드 | `cargo nextest run -p avocet-mcp -p avocet-codegen-cranelift -p avocet-codegen-mlir -p avocet-mir`(1만 줄 벤치 바이너리는 따로 실행) | 새 실패 0건 | 213개 통과, 벤치 2개 통과 |
| CLI 회귀 | 진단·예제·패키지·WASM·LSP·MCP CLI 바이너리 18개 | 새 실패 0건 | 192개 중 191개 통과, WASM 픽스처 `part_1`이 60초 제한 초과. `wasm_cli_e2e`만 다시 실행해 78개 모두 통과(`part_1`은 52초) |
| 정적 검사 | `cargo clippy --workspace --all-targets` | 경고 0건 | 통과 |
| 문서 검사 | `.venv/Scripts/python.exe tools/check-docs.py` | 문제 0건 | 통과 |

## 위험과 복구

- 기존 프로그램은 타입을 공개하거나 함수의 공개 범위를 줄여야 한다. 진단이 두 방법을 모두 안내한다.

## 결과

공개 시그니처의 비공개 타입을 모든 명령과 타깃이 같은 소스 진단으로 거부한다. Windows x86-64에서만 실행했다. 전체 워크스페이스 회귀는 모든 hotfix를 마친 뒤 한 번 실행한다.
