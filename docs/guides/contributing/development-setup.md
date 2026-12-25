# 개발 환경 설정

## 준비

| 도구 | 용도 | 필수 |
| --- | --- | :---: |
| 안정판 Rust 1.85 이상 | 빌드 | ● |
| C 컴파일러와 링커. Windows는 Visual Studio Build Tools | 네이티브 링크 | ● |
| [`cargo-nextest`](https://nexte.st/) | 테스트 실행 | ● |
| LLVM `clang` | Release 백엔드 테스트, 푸시 전 로컬 테스트 | |
| Python 3.12 이상과 NumPy | 문서 검사, 로컬 테스트 스크립트, 패키징, Python FFI 테스트 | |
| Node.js | VS Code 확장 | |
| Wasmtime | WASM 테스트, 푸시 전 로컬 테스트 | |

## 빌드와 검사

저장소 루트에서 실행한다.

```sh
cargo build -p avocet-cli -p avocet-rt
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
python tools/check-docs.py
python tools/run-local-tests.py
```

마지막 명령은 모든 테스트와 속도 측정을 실행하고 보고서를 만든다. CI는 플랫폼에 의존하는 테스트만 실행하고 나머지는 이 보고서로 확인하므로, `main`에 푸시하기 전에 실행해 보고서를 함께 커밋한다. [로컬 테스트](../../quality/testing-strategy.md#로컬-테스트)

작은 변경은 `cargo test -p <크레이트>`로 관련 테스트부터 실행한다. 선택 도구가 없으면 해당 테스트를 건너뛴다. 건너뛰지 않게 하려면 [필수 검사 변수](../../reference/environment-variables.md#테스트)를 설정한다.

## 어디를 고치는가

| 바꿀 것 | 먼저 볼 문서 | 코드 |
| --- | --- | --- |
| 문법이나 의미론 | [명세](../../spec/README.md) | `crates/avocet-parser`, `avocet-hir`, `avocet-mir` |
| 메모리 관리 | [메모리 구조](../../architecture/memory-management.md) | `crates/avocet-mir`, `runtime/avocet-rt` |
| 코드 생성 | [컴파일러 구조](../../architecture/compiler.md) | `crates/avocet-codegen-*`, `avocet-abi` |
| 표준 라이브러리 | [API 호환성](../../design/stdlib/api-compatibility.md) | `stdlib`, `runtime/avocet-rt` |

변경 규모에 따른 문서 절차는 [문서 관리 정책](../../documentation-policy.md#변경-절차), 테스트 작성 규칙은 [테스트 전략](../../quality/testing-strategy.md#작성-규칙), 커밋 규칙은 [`AGENTS.md`](../../../AGENTS.md)에 있다.
