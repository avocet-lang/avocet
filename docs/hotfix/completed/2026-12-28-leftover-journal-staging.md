# Hotfix: 강제 종료 뒤 남은 저널 준비 폴더가 `pkg add`를 계속 막음

상태: `completed` | 담당: `Claude` | 작성일: `2026-12-28` | 완료일: `2026-12-28`

## 문제

### 현재 동작

`avocet pkg add`나 `remove`가 복구 저널을 준비하는 동안 강제 종료되면, 그 작업 공간에서 이후의 `pkg add`와 `remove`가 모두 실패한다. 다시 실행해도 풀리지 않고 오류에 경로가 없다.

```text
error: failed to create recovery journal staging: 파일이 이미 있으므로 만들 수 없습니다. (os error 183)
```

매니페스트와 lockfile은 아직 바꾸기 전이므로 손상되지 않는다.

### 기대 동작

중단된 명령이 남긴 준비 폴더가 이후의 명령을 막지 않고, 다음 변경 때 정리된다.

### 재현

패키지가 있는 작업 공간에 `.avocet/transactions/manifest-lock-stage-0` 폴더를 만들고 `avocet pkg add dep --path ../dep`를 실행한다. 폴더를 지우면 성공한다.

## 영향과 원인

- 영향받는 사용자·기능·타깃: 모든 플랫폼의 `pkg add`·`remove`. 실행 확인은 Windows에서만 했다.
- 원인 판단: 확인됨.
  - 준비 폴더의 이름이 `manifest-lock-stage-<번호>`이고 번호가 프로세스마다 0부터 시작해, 새 프로세스도 같은 이름을 쓴다.
  - 복구 단계는 활성화된 저널인 `manifest-lock`만 확인하고 준비 폴더를 정리하지 않는다.
- 근거: [`lib.rs`](../../../crates/avocet-pkg/src/lib.rs)의 `replace_manifest_and_lock`과 `recover_transaction`. 저널 준비 중에 프로세스를 중단시키는 테스트에서 다음 프로세스가 위 오류로 실패했다.
- 명세상 제한인지 구현 결함인지: 구현 결함이다.

## 범위

### 포함

- 남은 준비 폴더와, 커밋 뒤 정리 전에 중단되어 남은 `manifest-lock-committed-*` 폴더의 정리.

### 제외

- 저널의 형식과 복구 순서 변경.

## 관련 계약과 설계

- 설계: [RFC-0024의 캐시 및 트랜잭션](../../rfcs/0024-package-resolution-and-update.md). 남은 폴더의 정리 규칙을 추가했다.
- 명세: 언어 의미론과 관계없다.
- 기존 회귀 테스트: `process_crash_recovers_before_or_after_lock_commit`, `transaction_failure_injection_covers_replace_and_recovery_boundaries`. 저널 준비 중의 강제 종료는 다루지 않았다.

## 수정 계획

1. [x] 폴더를 만들어 재현하고, 실제 프로세스 중단으로도 생기는지 확인한다.
2. [x] 작업 공간 잠금을 얻은 상태에서 남은 폴더를 정리하고, 준비 폴더의 이름을 프로세스마다 다르게 한다.
3. [x] 두 중단 지점과 이전 버전이 남긴 이름을 테스트한다.
4. [x] RFC, CHANGELOG와 이 계획의 결과를 갱신한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 재현 사례 | `leftover_transaction_directories_do_not_block_later_changes` | 중단 뒤 새 프로세스의 `pkg add` 성공, 남은 폴더 0개 | 통과. 수정 전에는 `os error 183`으로 실패 |
| CLI | 위 재현 절차 | 폴더를 지우지 않아도 성공 | 통과 |
| 관련 회귀 | `avocet-pkg`와 CLI의 `packages_*` 테스트 | 모두 통과 | 통과: 114건 |
| 포맷·린트·문서 검사 | `cargo fmt --check -p avocet-pkg`, `cargo clippy --offline -p avocet-pkg --all-targets`, `python tools/check-docs.py` | 문제 0건 | 통과 |

## 위험과 복구

- 회귀 가능성이 있는 영역: 다른 프로세스가 쓰는 폴더를 지우는 경우. 정리는 작업 공간 잠금을 얻은 뒤에만 하므로 생기지 않는다.
- 실패 시 복구 또는 변경 되돌리기: 이 변경을 되돌린다. 저널 형식은 같다.
- 이전 버전에서의 우회 방법: 실행 중인 `avocet pkg` 명령이 없을 때 `manifest-lock-stage-0` 폴더를 지운다.

## 결과

`replace_manifest_and_lock`이 저널을 준비하기 전에 `manifest-lock-stage-*`와 `manifest-lock-committed-*` 폴더를 지운다. 준비 폴더의 이름에 프로세스 번호를 넣었으므로, 다른 프로그램이 파일을 열고 있어 지우지 못해도 새 명령은 계속된다.

Linux와 macOS 실행, 원격 CI는 미실행이다.
