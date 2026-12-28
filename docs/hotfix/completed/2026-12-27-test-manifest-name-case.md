# Hotfix: 테스트가 매니페스트 이름을 소문자로 써서 Linux에서 실패함

상태: `completed` | 담당: `미정` | 작성일: `2026-12-27` | 완료일: `2026-12-28`

## 문제

### 현재 동작

테스트 2건이 매니페스트를 `Avocet.toml`이 아니라 `avocet.toml`로 만든다. 파일 이름의 대소문자를 구분하는 Linux에서는 항상 실패한다.

| CI 작업 | 테스트 | 파일 |
| --- | --- | --- |
| Ubuntu 1/3 | `a_workspace_package_exports_constants_to_wasm` | [`language_imported_const_e2e.rs`](../../../crates/avocet-cli/tests/language_imported_const_e2e.rs) |
| Ubuntu 2/3 | `a_workspace_package_with_its_own_module` | [`wasm_cross_module_e2e.rs`](../../../crates/avocet-cli/tests/wasm_cross_module_e2e.rs) |

```text
error: could not find `Avocet.toml` in '/tmp/avocet_imported_const_package_16843' or any parent directory
```

### 기대 동작

두 테스트가 Linux, macOS, Windows에서 통과한다.

### 재현

Linux에서 실행한다.

```sh
cargo nextest run -p avocet-cli -E 'test(=a_workspace_package_exports_constants_to_wasm) | test(=a_workspace_package_with_its_own_module)'
```

원격 CI [52115126009](https://github.com/avocet-lang/avocet/actions/runs/52115126009)에서 실패를 관찰했다. 로컬 Linux에서는 실행하지 않았다.

## 영향과 원인

- 영향받는 사용자·기능·타깃: 사용자 영향은 없다. Linux의 CI가 실패한다.
- 원인 판단: 테스트의 파일 이름이 틀렸다. 매니페스트 이름은 `Avocet.toml`이다.
- 근거: 같은 CI 실행의 macOS에서는 두 테스트가 통과했다. 테스트는 `a3d5af0`에서 추가됐지만, 직전에 성공한 CI의 필터에는 두 파일이 없었다. `b2a565d`가 필터를 없애면서 Linux에서 실행됐다.
- 명세상 제한인지 구현 결함인지: 테스트의 결함.

## 범위

### 포함

- 두 테스트의 매니페스트 이름 6곳. 저장소의 다른 테스트와 도구에는 소문자 이름이 없다.

### 제외

- 컴파일러가 소문자 이름도 받아들이게 하는 변경

## 관련 계약과 설계

- 명세: [매니페스트 표준](../../spec/package-manifest.ko.md), 변경 없음
- 기준: [테스트 전략](../../quality/testing-strategy.md)

## 수정 계획

1. [x] 두 파일의 `avocet.toml`을 `Avocet.toml`로 고친다.
2. [x] Linux에서 두 테스트를 실행하고 이 계획의 결과를 갱신한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 남은 소문자 이름 | `git grep -nE '[^A-Za-z]avocet\.toml' -- crates tests tools` | 결과 없음 | 통과 |
| 재현 사례 | 위 재현 명령을 Linux와 Windows에서 실행 | 2건 모두 통과 | Linux(WSL Ubuntu)와 Windows에서 통과. 원격 CI도 통과. [회귀 검증](../../reports/release-validation/0.1.8-hotfix-regression.md) |
| 문서 검사 | `python tools/check-docs.py` | 통과 | 통과 |

Windows에서 통과한 것만으로는 완료로 보지 않는다. 수정 전에도 통과했기 때문이다.

## 위험과 복구

- 회귀 가능성이 있는 영역: 없음. 테스트 입력만 바꾼다. Linux에서 처음으로 매니페스트 검색 이후까지 실행되므로 다른 실패가 드러날 수 있다.
- 실패 시 복구 또는 변경 되돌리기: 테스트 변경을 되돌린다.

## 결과

두 테스트의 매니페스트 이름 6곳을 `Avocet.toml`로 고쳤다. 두 테스트는 Linux에서 WASM 빌드와 실행까지 통과한다. 원격 CI에서도 통과했다.
