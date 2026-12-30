# Hotfix: 소스의 `use py` 글자 때문에 작업 공간 빌드 캐시가 꺼짐

상태: `completed` | 담당: `Claude` | 작성일: `2026-12-30` | 완료일: `2026-12-30`

## 문제

### 현재 동작

Python을 쓰지 않는 작업 공간도 문자열이나 주석에 `use py `라는 글자가 있으면 빌드 캐시를 쓰지 않는다. 바뀐 것이 없는 `avo`의 Release 빌드가 매번 5초 이상 걸린다. 반대로 `use  py "math"`처럼 `use py ` 글자와 다르게 띄어 쓴 Python import는 찾지 못해, 캐시를 쓰면 안 되는 작업 공간이 캐시를 쓴다.

### 기대 동작

`use py` 선언이 있을 때만 캐시를 끈다. 바뀐 것이 없는 `avo`를 다시 빌드하면 `Reused cached`를 출력한다.

### 재현

`avo`에서 `avocet build --release`를 두 번 실행한다. 두 번째도 `Built [release]`를 출력하고 `target/release/avo.exe.avocet-cache`가 생기지 않는다. `avo`에서 이 글자가 있는 곳은 `src/sema/check_test.avo`의 테스트용 문자열 하나다. 복사본에서 그 글자만 바꾸면 두 번째 빌드가 캐시를 재사용하고 7.4초에서 0.15초로 준다.

## 영향과 원인

- [`main.rs`](../../../crates/avocet-cli/src/main.rs)의 `package_c_import_dirs`가 `use py `와 `use c `를 소스 글자에서 찾았다. 구현 결함이다.
- `use c `도 같은 방법이어서, 글자만 있는 폴더의 파일까지 입력 지문에 들어갔다.
- 모듈별 LLVM 오브젝트와 함수별 Cranelift 캐시는 정상이다. 그러나 프런트엔드, 네이티브 검사, 함수 선별, 링크는 줄여 주지 않는다.

## 범위

### 포함

- `use c`와 `use py` 선언의 판정.

### 제외

- [Python을 쓰는 작업 공간의 캐시 지원](../2026-12-30-python-workspace-build-cache.md).
- 소스가 바뀐 빌드의 시간 단축.
- [`--verbose`를 켜거나 끄면 `llvm-cache`가 `2/55`로 떨어지는 문제](../2026-12-30-llvm-object-cache-global-names.md).

## 관련 계약과 설계

- [작업 공간 빌드 캐시 설계](../../design/tooling/workspace-build-cache.md), [빌드 가이드](../../guides/avocet-build.md#작업-공간-빌드-캐시).

## 수정 계획

1. [x] 캐시가 꺼지는 조건과 `avo`에서 걸리는 소스를 확인한다.
2. [x] [`avocet_parser::foreign_imports`](../../../crates/avocet-parser/src/lib.rs)가 파서와 같은 토큰 순서로 외부 import를 찾고, 캐시가 이를 쓰게 한다.
3. [x] 문자열·주석·띄어쓰기 회귀 테스트를 추가하고 설계 문서를 고친다.
4. [x] `avo`의 연속 빌드와 관련 회귀를 확인한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 판정 | `only_a_python_import_turns_the_build_cache_off` | 글자만 있으면 재사용하고, 선언이 있으면 띄어쓰기와 관계없이 다시 빌드 | 수정 전 실패, 수정 후 통과 |
| 실제 작업 공간 | `avo`에서 `avocet build --release`와 `avocet build` 연속 실행 | 두 번째부터 `Reused cached` | 통과. 5.5초 이상에서 약 1초 이하(다른 테스트와 함께 실행) |
| 관련 회귀 | `packages_*`, `ffi_*`, `cli_attributes_e2e`, `avocet-parser` | 모두 통과 | 183개 통과 |

## 위험과 복구

- 판정이 Python import를 놓치면 오래된 실행 파일을 재사용할 수 있다. 토큰 순서가 `parse_use_decl`과 어긋나지 않게 함께 고친다.
- 캐시를 확인할 때마다 모든 소스의 토큰을 만든다.

## 결과

`avocet_parser::foreign_imports`가 소스의 토큰에서 `use c "..."`와 `use py "..."`를 찾고, `package_c_import_dirs`가 이를 쓴다. 문자열과 주석은 캐시를 끄지 않고, 선언은 띄어쓰기와 관계없이 끈다. Python을 쓰는 작업 공간은 여전히 캐시를 쓰지 않는다.
