# Hotfix: Windows에서 복구 저널 활성화가 간헐적으로 실패함

상태: `complete` | 담당: `Claude` | 작성일: `2026-12-28`

## 문제

### 현재 동작

Windows에서 매니페스트와 lockfile을 함께 바꾸는 명령(`avocet pkg add`·`remove`)이 가끔 다음 오류로 끝난다. 다시 실행하면 대개 성공한다.

```text
failed to activate recovery journal '…\.avocet\transactions\manifest-lock': 액세스가 거부되었습니다. (os error 5)
```

### 기대 동작

- 다른 프로세스가 저널의 파일을 잠깐 여는 동안에는 기다렸다가 저널을 활성화한다.
- 접근 거부가 계속되면 정해진 시간 뒤에 같은 오류를 내고, 매니페스트와 lockfile은 그대로 둔다.

### 재현

부하가 있는 상태에서 실행한다.

```text
cargo nextest run --offline -p avocet-pkg --stress-count 60 -E "test(transaction_failure_injection_covers)"
```

## 영향과 원인

- 영향받는 사용자·기능·타깃: Windows의 `pkg add`·`remove`와 중단된 트랜잭션의 복구.
- 원인 판단: 다른 소프트웨어가 방금 쓴 저널 파일을 잠깐 여는 동안 이름을 바꾸려 해서 실패한다. Windows는 디렉터리 안의 파일이 하나라도 열려 있으면 그 디렉터리의 이름 바꾸기를 오류 5로 거부하는데, 코드는 한 번만 시도하고 포기했다. 어느 프로그램이 여는지는 확정하지 못했다([결과](#결과)).
- 근거: [2차 회귀 검증](../../reports/release-validation/0.1.8-hotfix-regression-2.md)의 간헐 실패 기록. [`lib.rs`](../../../crates/avocet-pkg/src/lib.rs)의 `durable_rename_directory`는 수정 전에 `MoveFileExW`를 한 번만 호출했다. 같은 파일의 `replace_file`은 오류 5·32·33을 다시 시도한다.
- 명세상 제한인지 구현 결함인지: 구현 결함. RFC-0024는 Windows에서 제한된 횟수만큼 다시 시도한 뒤 실패하도록 정한다.

## 범위

### 포함

- 원인 확인, `durable_rename_directory`의 Windows 구현과 회귀 테스트.

### 제외

- [Windows 신규 실행 파일 실패](../2026-12-26-windows-new-exe-failures.md). 증상은 비슷하지만 대상과 단계가 다르다.
- 저널의 형식과 복구 순서 변경.

## 관련 계약과 설계

- 설계: [RFC-0024의 캐시 및 트랜잭션](../../rfcs/0024-package-resolution-and-update.md). 제한 재시도 후 실패, 삭제 후 이름 바꾸기 금지. 이 계획은 설계를 바꾸지 않는다.
- 명세: 언어 의미론과 관계없다.
- 기존 회귀 테스트: `transaction_failure_injection_covers_replace_and_recovery_boundaries`, `process_crash_recovers_before_or_after_lock_commit`, `atomic_replace_retries_windows_sharing_conflicts_and_preserves_old_on_failure`.

## 수정 계획

1. [x] 우리 핸들인지 다른 프로세스인지 확인하고, 점유하는 시간을 잰다.
2. [x] 결과에 맞춰 `durable_rename_directory`를 고친다. 이름 바꾸기는 한 번의 원자적 호출로 유지한다.
3. [x] 잠깐 막힌 경우의 성공과 계속 막힌 경우의 오류·원본 보존을 테스트한다.
4. [x] 부하 상태에서 200회 이상 반복하고 결과를 기록한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 원인 | 실패한 순간에 파일을 쓰는 프로세스와 점유 시간 | 우리 핸들인지 다른 프로세스인지 판별함 | 판별함. 우리 핸들이 아님. 여는 프로그램은 미확정 |
| 재현 사례 | rustc 6개의 부하에서 위 테스트를 `--stress-count 25`로 10개 동시 실행 | 200회 이상, 실패 0건 | 250회 모두 통과. 같은 때 수정 전 코드도 68회 중 0회 실패해 효과의 근거는 아님 |
| 수정 전후 비교 | rustc 16개의 부하에서 두 바이너리를 4개씩 동시 실행 | 수정 전만 실패 | 수정 전 88회 중 3회 실패, 수정 후 76회 중 0회 실패. 수정 후에도 막힘이 3번 있었고 51~68ms 뒤 성공 |
| 영구적인 거부 | `journal_rename_waits_for_open_files_and_reports_lasting_denial` | 제한 시간 뒤 오류, 저널 원본 보존 | 통과. 수정 전 코드에서는 실패 |
| 활성화 실패 뒤의 파일 | 기존 테스트의 `journal-activate` 실패 주입 | 매니페스트와 lockfile 보존 | 통과 |
| 관련 회귀 | `cargo nextest run --offline -p avocet-pkg`, `-p avocet-cli --test packages_workspace_e2e --test packages_docs_registry_and_build_cache_e2e` | 모두 통과 | 40건과 30건 통과 |
| 포맷·린트·문서 검사 | `cargo fmt --check -p avocet-pkg`, `cargo clippy --offline -p avocet-pkg --all-targets`, `python tools/check-docs.py` | 문제 0건 | 통과 |

## 위험과 복구

- 회귀 가능성이 있는 영역: 접근이 계속 거부되는 환경에서는 오류가 약 5초 늦게 나온다. 그동안 작업 공간 잠금도 유지한다.
- 실패 시 복구 또는 변경 되돌리기: 이 변경을 되돌리면 한 번만 시도하던 동작으로 돌아간다. 저널 형식은 같다.

## 결과

[`lib.rs`](../../../crates/avocet-pkg/src/lib.rs)의 Windows `durable_rename_directory`가 오류 5·32·33을 최대 5초 동안 다시 시도한다. 간격은 5ms에서 시작해 100ms까지 늘어난다. 다른 오류는 바로 보고한다. 이름 바꾸기는 여전히 `MoveFileExW` 한 번으로 끝나고 실패한 호출은 아무것도 바꾸지 않으므로, 저널의 원자성과 복구 순서는 같다. 저널 활성화와 커밋 뒤의 정리가 모두 이 함수를 쓴다.

### 원인 조사

- 디렉터리 안의 파일을 열어 두면 공유 모드와 관계없이 오류 5가 났다. 디렉터리 자체를 삭제 공유 없이 열면 오류 32가 났다. 따라서 관찰한 오류 5는 저널 안의 파일이 열려 있었다는 뜻이다.
- 우리 핸들이 아니다. 저널 파일을 쓰는 함수는 반환할 때 핸들을 닫는다. 진단 코드를 넣은 사본에서 막힘 9번이 모두 재시도만으로 풀렸다. 그동안 이 프로세스에서 핸들을 닫는 코드는 실행되지 않았다.
- 막힌 시간은 20~434ms였다. 진단에 걸린 시간도 들어 있다. 200ms를 넘으므로 `replace_file`의 재시도 한도(50ms씩 4번)로는 부족하다.
- 파일을 쓰는 프로세스를 조회했지만 아무것도 나오지 않았다. 같은 방법은 일부러 파일을 연 다른 프로세스를 찾아냈다. 한 번은 조회 자체가 159ms 걸렸고, 끝났을 때는 막힘이 풀려 있었다.
- 이 PC에서는 AhnLab V3의 필터 드라이버와 Windows Search가 실행 중이다. 관찰은 백신의 실시간 검사와 맞지만, 관리자 권한의 추적이나 V3를 끈 비교를 하지 않아 가설로 남긴다.

### 남은 제한

- 5초 넘게 막히면 여전히 실패한다.
- 비정상 종료로 `.avocet/transactions/manifest-lock-stage-0`이 남으면 이후 `pkg add`가 `os error 183`으로 계속 실패한다. 이 수정 전부터 있던 별개의 결함이며 [다른 계획](2026-12-28-leftover-journal-staging.md)에서 고쳤다.
- 원격 Windows CI와 전체 작업 공간 테스트는 실행하지 않았다. Linux와 macOS의 구현은 바꾸지 않았다.
