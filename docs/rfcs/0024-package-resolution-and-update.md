# RFC-0024: 패키지 의존성 해석과 업데이트 정책

- **상태:** Accepted
- **작성일:** 2026-12-22
- **관련 구성 요소:** `avocet-pkg`, CLI, 컴파일러, LSP, MCP
- **관련 문서:** [패키지 관리자 설계](../design/tooling/package-manager.md), [매니페스트 표준](../spec/package-manifest.ko.md), [패키지 CLI 안내](../guides/avocet-pkg.md), [RFC-0032](0032-tag-based-git-dependencies.md)

> **일부 대체됨 (2026-12-30):** [RFC-0032](0032-tag-based-git-dependencies.md)가 아래 내용을 바꿨다. 본문은 승인 당시의 기록으로 남기며, 다른 부분은 RFC-0032가 우선한다. 표에 없는 내용은 그대로 유효하다.
>
> | 이 문서의 내용 | 지금의 규칙 |
> | --- | --- |
> | `branch`, `rev`, 기본 브랜치의 사용과 갱신. 기존 매니페스트 문법 유지 | [선언](0032-tag-based-git-dependencies.md#선언), [태그 형식](0032-tag-based-git-dependencies.md#태그-형식) |
> | `pkg update`가 고르는 커밋, 옮겨진 태그의 처리, 갱신 결과의 표시 | [명령별 동작](0032-tag-based-git-dependencies.md#명령별-동작) |
> | lock v2의 형식과 v1의 이행 | [잠금 파일](0032-tag-based-git-dependencies.md#잠금-파일), [잠금 파일 이행](0032-tag-based-git-dependencies.md#잠금-파일-이행) |
> | `repositories/`와 커밋별 스냅샷 경로 | [캐시 구조](0032-tag-based-git-dependencies.md#캐시-구조) |
> | 스냅샷을 Git 원본과 대조하는 검증, LSP와 MCP의 스냅샷 검증 | [스냅샷 확인](0032-tag-based-git-dependencies.md#스냅샷-확인) |
> | 이전 커밋과 새 커밋의 스냅샷 공존, 잠금 없이 스냅샷을 읽는 빌드 | [스냅샷 교체](0032-tag-based-git-dependencies.md#스냅샷-교체) |

## Summary

이 RFC는 `Avocet.toml`을 의존성 요구 선언, `Avocet.lock`을 확정된 의존성 그래프의 권위 있는 기록, `.avocet/deps`를 재생성 가능한 소스 캐시로 정의한다. 일반 빌드와 분석은 유효한 잠금 결과를 유지하고 네트워크 최신화를 하지 않는다. `avocet pkg update [NAME...]`만 원격의 가변 Git 참조를 명시적으로 갱신한다. 잠금 파일은 전체 그래프 검증이 성공한 뒤 원자적으로 교체한다.

이번 RFC는 패키지 레지스트리, 범용 버전 제약 해석기, 동일 이름 다중 버전, 바이너리 재현 빌드를 설계하거나 구현하지 않는다.

## Motivation

현재 `avocet-pkg`는 매니페스트의 `path`와 Git 의존성을 해석하고 SHA-256 체크섬을 계산한다. `Avocet.lock`에는 결과가 기록되지만 해석 입력으로 사용되지 않는다. `resolve_workspace`는 기존 잠금 파일을 읽지 않으며, 원격 Git 체크아웃은 요청된 ref가 캐시에 없을 때만 fetch한다. 따라서 기존 `branch` 또는 ref 없는 의존성은 `pkg lock`만으로 원격 최신 커밋을 따라가지 않는다.

현재 캐시는 `.avocet/deps/<name>` 하나를 사용한다. 이름이 저장소 식별자와 커밋을 구별하지 않으며, 캐시 상태가 해석 결과에 영향을 줄 수 있다. 이 동작은 삭제 후 재복제라는 수동 절차를 요구하고, 잠금 파일만으로 새 환경에서 동일 커밋을 복원하는 계약도 제공하지 않는다.

관련 구현은 [`resolve_workspace`](../../crates/avocet-pkg/src/lib.rs), [`checkout_git_dependency`](../../crates/avocet-pkg/src/lib.rs), CLI의 [`pkg lock`](../../crates/avocet-cli/src/main.rs)에 있다. 현재 안내서의 “잠금 파일은 해석 결과를 기록하고 해석 입력으로 읽지 않는다”는 설명은 구현과 일치한다. 설계 문서의 같은 매니페스트·소스가 같은 lock을 만든다는 불변식은 잠금 파일 기반 재현성까지 보장하지 않는다.

## Proposed Design

### 책임과 불변조건

1. `Avocet.toml`은 직접 의존성과 사용자가 요청한 `path`, Git URL 및 `branch`/`tag`/`rev` 제약을 선언한다.
2. `Avocet.lock`은 정규화된 의존 그래프와 각 외부 Git 소스의 전체 커밋 SHA, 소스 체크섬, 의존 관계를 기록한다. 이 문서가 잠금 파일의 권위 있는 해석 입력이다.
3. 캐시는 잠금된 커밋의 소스를 제공할 뿐 패키지 선택권을 갖지 않는다. 캐시 삭제는 선택 결과를 바꾸지 않는다.
4. 모든 도구는 공통 `avocet-pkg` 해석 결과를 사용한다. 백엔드별로 의존성을 다시 선택하지 않는다.
5. 일반 `check`, `build`, `run`, `test`, `doc`은 lock을 입력으로 사용한다. lock이 없거나 root/전이 선언 fingerprint가 달라졌으면 새/변경 선언만 해석해 lock을 생성·조정하되 기존 유효 Git SHA는 유지한다. LSP/MCP는 lock을 읽기만 하며 없거나 오래되면 읽기 전용 진단을 내고 네트워크/파일 쓰기 없이 분석한다.
6. 소스 재현성은 동일 잠금 파일로 같은 외부 소스 커밋을 선택하는 보장이다. 컴파일러, 플랫폼, 도구 체인, 환경 및 path 의존성을 포함하는 바이너리 완전 재현성은 보장하지 않는다.

### 명령 의미

| 명령 | 계약 |
| --- | --- |
| `avocet pkg lock` | 매니페스트와 기존 lock을 조정한다. 유효 잠금 항목을 유지하고 새/변경 항목은 선언 ref로 해석한다. 제거되거나 도달 불가능한 항목은 정리한다. 가변 ref를 최신화하지 않는다. |
| `avocet pkg update` | 도달 가능한 모든 업데이트 가능 Git 의존성을 원격에서 재해석한다. |
| `avocet pkg update NAME...` | 이름으로 선택한 업데이트 가능 패키지와 그 변경으로 영향을 받는 전이 그래프를 갱신한다. 다른 패키지는 가능한 한 lock 상태를 유지한다. |
| `avocet pkg update --dry-run` | 후보 그래프와 차이를 표시하고 lock을 쓰지 않는다. |
| `avocet pkg lock --check` | 구조 및 선언 일치를 검사하고 파일을 변경하지 않는다. 기본적으로 네트워크에 접근하지 않는다. |
| `avocet pkg add NAME ...` | 선언과 lock을 후보로 갱신한다. 정상 오류에서는 기존 두 파일을 보존한다. |
| `avocet pkg remove NAME...` | 선언 제거 후 도달 그래프를 재해석한다. 정상 오류에서는 기존 두 파일을 보존한다. |
| `avocet pkg tree` | 공통 resolver의 lock 그래프를 표시하며 원격 최신화하지 않는다. |

전체 update는 최종 후보 그래프에서 도달 가능한 모든 가변 Git 의존성을 대상으로 한다. 새로 발견된 의존성은 선언 ref/제약으로 해석한다. 한 트랜잭션 안에서 같은 저장소와 같은 가변 ref는 최초로 확정한 후보 SHA를 재사용한다.

빈 업데이트 대상은 정상 종료하며 “갱신 대상 없음”을 보고한다. 선택 이름은 해석된 그래프의 패키지 이름과 일치해야 한다. 모르는 이름은 오류다. 현재 패키지 식별이 이름 중심이고 동일 이름 다중 인스턴스를 지원하지 않으므로, 선택 문법은 현재 패키지 이름만 사용한다. 같은 이름 충돌은 임의 선택하지 않고 명시적 충돌 오류로 처리하며, 동일 이름 다중 버전과 확장 식별 문법은 후속 RFC 범위다. path 항목은 업데이트 대상에서 제외하며, 사용자가 path 패키지를 선택하면 `local path`로 유지됨을 보고한다. `tag`와 `rev`는 update에서도 고정한다. 새 tag 또는 rev는 매니페스트 변경 후 `pkg lock`으로 확정한다. 선택 update는 최소 변경한다. 선택된 패키지의 직접 ref만 최신화하고, 바뀐 패키지 closure에서 필요한 전이 선언만 재해석한다. 선택되지 않은 패키지는 현재 lock이 선언 조건을 만족하면 SHA를 유지한다. 공유 전이 패키지의 요구 조건이 서로 충돌하거나 단일 버전 제한으로 만족할 수 없으면 어느 쪽도 임의 선택하지 않고 `DEPENDENCY_CONFLICT` 오류로 전체 업데이트를 중단한다.

### Git 참조와 잠금 정책

| 선언 | 일반 해석 | `pkg update` |
| --- | --- | --- |
| `git`만 | lock된 전체 커밋 | 원격 HEAD가 가리키는 기본 브랜치의 커밋 |
| `git` + `branch` | lock된 커밋 | 해당 원격 브랜치 HEAD |
| `git` + `tag` | lock된 커밋 | 변경하지 않음. 선언된 tag가 lock과 불일치하면 명시적 lock 갱신/오류 절차를 요구 |
| `git` + `rev` | lock된 커밋 | 변경하지 않음 |
| `path` | 선언 경로의 로컬 소스 | 원격 업데이트 대상 아님 |

기본 브랜치는 `main`/`master`를 가정하지 않고 원격 HEAD 심볼릭 참조로 확인한다. 이를 확인하지 못하면 원격 URL과 Git 오류를 포함해 실패한다. 브랜치 삭제, fetch 실패, ref의 모호성은 오류다. force-push 뒤 기존 잠금 SHA가 원격에서 사라져도 일반 해석이 다른 SHA로 대체하지 않는다. 명시적 update가 최신 브랜치 커밋을 가져올 수 있을 때에만 잠금이 이동한다.

Tag는 lightweight와 annotated 모두 peel된 커밋 SHA로 기록한다. 명시적 원격 조회에서 이동을 확인하면 경고하고 기존 SHA를 유지한다. 일반 빌드는 tag 이동 확인을 위해 네트워크에 접근하지 않는다. `rev`는 해석 시 전체 SHA로 정규화해 저장하고, 축약 SHA나 Git revision 표현이 모호하거나 변할 수 있으면 거부한다. 커밋 SHA는 객체 선택자이며 작성자 신뢰 증명이 아니다.

### 잠금 파일 및 그래프

v1은 선언 fingerprint와 source digest를 분리하지 않고 resolver 입력도 아니다. 이 RFC는 lock을 선택의 권위 있는 입력으로 바꾸므로 v2가 필요하다. v1은 자동 최신화 없이 SHA/선언을 보존해 이행할 수 있을 때만 변환하고, 그 외에는 명시적 재잠금을 요구한다. v2의 선언 일치 정보는 각 패키지의 정규화된 의존성 선언과 의존성 해석 관련 metadata fingerprint다. 추가 필드는 캐시 경로, 타임스탬프, 절대 경로, 인증 정보 또는 환경 변수를 포함하지 않는다. URL은 인증 정보를 제거한 안정적 출처로 기록한다. 직렬화는 패키지 ID와 의존 ID의 바이트 순 정렬을 사용하며 같은 그래프는 동일한 TOML을 만든다.

검증은 구분한다. (1) 구조 검증은 TOML, 형식, 필수 필드, 중복 ID, 그래프와 SHA 형식을 검사한다. (2) 선언 일치 검증은 root 및 전이 패키지 각각의 정규화된 dependency declaration fingerprint, 출처/ref와 그래프 엣지를 비교한다. (3) 선택적 source 검증은 canonical Git tree/blob digest와 실제 immutable snapshot digest를 각각 확인한다. Git 객체가 정상이어도 실제 snapshot 파일이 변조될 수 있으므로, compiler와 개발 도구가 사용하는 파일의 digest를 검증된 Git 원본과 대조한다. 어느 한 단계의 성공도 다른 단계의 성공을 대신하지 않는다. path 소스의 편집은 정상이며 무결성 오류가 아니라 source fingerprint 변경 및 캐시 무효화다.

`pkg lock --check`는 구조 및 선언 일치를 검사하고 lock을 쓰지 않는다. `--verify-sources`는 선택적으로 cache 안의 canonical Git source와 snapshot을 대조하지만 항상 네트워크에 접근하지 않는다. 필요한 전이 source가 cache에 없어 선언 일치를 확인할 수 없으면 기본 check도 실패한다. `--verify-sources`에서 source 무결성을 확인할 수 없어도 실패하며 성공으로 보고하지 않는다. 반면 실제 빌드 및 분석은 사용하는 Git immutable snapshot의 무결성을 필수로 검증한다. lock 손상은 `LOCK_INVALID`, 선언 불일치는 `LOCK_OUT_OF_DATE`, 소스 확보 실패는 `SOURCE_UNAVAILABLE`, digest 불일치는 `SOURCE_INTEGRITY`로 구분한다. lock check가 전이 패키지 선언 fingerprint를 검사해야 하는데 해당 source가 cache에 없으면 선언 일치 검증은 미완료다. 성공으로 보고하지 않고 `SOURCE_UNAVAILABLE`로 실패하며, 구조 검증, 선언 일치 검증, 선택적 source 무결성 검증의 결과를 구분해 표시한다. 새 잠금이 없거나 매니페스트가 변경된 경우 `pkg lock`에서 변경분만 해석한다. lock된 커밋이 캐시에 없으면 해당 SHA를 fetch한다. 원격에서도 확보하지 못하면 실패하며 다른 커밋으로 대체하지 않는다. 체크섬 불일치는 손상/변조 오류다.

일반 CLI는 lock이 없으면 생성한다. root 또는 전이 선언이 바뀌면 기존 유효 SHA를 보존하고 새/변경 선언 및 필요한 closure만 해석해 조정한다. lock된 SHA가 캐시에 없으면 해당 SHA를 fetch하며 원격에서도 확보하지 못하면 다른 커밋으로 대체하지 않고 실패한다.

Fingerprint는 분리한다. **declaration fingerprint**는 정규화된 의존 선언과 해석 관련 metadata다. **source digest**는 Git immutable snapshot의 전체 유효 입력이다. path source 변경은 오류가 아니며 fingerprint 변화로 캐시를 무효화한다. path declaration fingerprint만 lock v2에 저장한다. path source fingerprint는 lock에 저장하거나 lock 유효성 조건으로 삼지 않고 매 빌드/분석 시 입력으로 계산한다. 따라서 path 소스만 편집해도 `--locked`는 실패하지 않는다. path 의존성 선언 자체가 바뀐 경우에만 lock 조정이 필요하다. **build input fingerprint**는 source digest, 그래프, native 설정, 타깃 및 관련 빌드 설정을 결합한다.

Git source digest의 입력 파일 집합은 운영체제와 빌드 타깃에 독립적인 패키지 원본 파일 집합이다. `Avocet.toml`, `.avo`, native metadata와 기타 패키지 안의 빌드 입력 일반 파일을 포함한다. 타깃별 native 선택이나 타깃별 추가 입력은 build input fingerprint에서 처리한다. Git source의 canonical digest는 checkout 파일이 아니라 Git tree/blob 원본 바이트를 사용하며, binary/text 구분 없이 내용 바이트를 보존하고 LF 변환을 적용하지 않는다. entry는 domain/version tag, 경로 길이+정규화 경로 바이트, file type, mode, content length, 원본 content bytes를 길이 prefix가 있는 순서로 인코딩해 해시 입력 경계를 모호하지 않게 한다. 경로는 `/` 정규화 후 바이트 순으로 정렬하고 Git mode를 정규화해 실행 비트를 보존한다. `.git`, `.avocet`, `target`, lock, 생성 산출물은 제외한다. checkout 설정에 따른 줄바꿈 차이에도 digest는 동일하다. 제외 대상 파일이 실제 빌드 입력으로 참조되면 제외를 적용하지 않고 입력으로 포함하거나, 정적 분류가 불가능하면 해당 의존성 digest를 검증할 수 없다는 오류로 처리한다. path source는 플랫폼 checkout 파일 바이트를 사용하며 바이너리에 줄바꿈 변환을 하지 않는다. 패키지 밖 입력은 build input fingerprint에 canonical path와 콘텐츠 정보를 반영한다. Git commit SHA는 Git 객체 식별, source digest는 package 입력 무결성, build input fingerprint는 분석/컴파일 입력 식별이며 서로 대체하지 않는다. path 의존성의 선언 경로/fingerprint만 lock에 기록한다. path source fingerprint는 lock에 저장하지 않고 빌드 및 분석 캐시 입력으로만 사용하며 일반 편집을 허용한다. 현재 같은 패키지의 여러 버전은 지원하지 않으며, 동일 이름이 서로 다른 소스/커밋을 요구하면 오류다. 순환 그래프는 기존 진단처럼 경로를 포함해 거부한다. 업데이트로 전이 의존성이 추가되면 해결해 lock에 넣고, 도달 불가능해진 항목은 제거한다.

### 캐시 및 트랜잭션

확정된 Git source는 immutable snapshot이며 사용 중 resolver가 변경하지 않는다. 같은 저장소의 이전/새 커밋을 동시 참조할 수 있어야 한다. 논리적 cache 구성요소는 저장소 객체, commit별 source snapshot, staging, 관리 metadata, recovery journal로 분리한다. 권장 경로는 `.avocet/deps/repositories/<패키지명>/`, `.avocet/deps/snapshots/<패키지명>/<커밋 12자>/`, `.avocet/deps/staging/`, `.avocet/deps/metadata/`, `.avocet/transactions/`, `.avocet/workspace.lock`이다. 실제 directory명과 물리 배치는 공개 API가 아닌 내부 구현이다. 저장소 ID는 가독성과 경로 길이를 위해 패키지 이름을 사용하며, 같은 패키지 이름의 Git 출처 URL이 바뀌면 기존 저장소 캐시의 원격 `origin` URL을 확인해 재복제한다. snapshot ID는 저장소 ID(패키지 이름)와 전체 commit SHA의 앞 12자 축약 해시를 사용하며(`Avocet.lock`에는 전체 commit SHA를 기록·검증), 필요 시 package 상대 경로와 cache format version으로 확장한다. 이번 구현은 프로젝트 내부 object cache와 commit별 snapshot 재사용을 지원하고, 가능한 경우 bare Git repository에서 검증된 tree/blob로 snapshot을 만든다. mutable checkout은 도구에 노출하지 않는다. 전역 공유 cache, 파일 중복 제거, partial clone, 병렬 fetch 및 고급 최적화는 후속 작업이다. 프로세스 간 안전한 수명 관리와 삭제 조건을 증명하지 못하면 자동 GC하지 않는다. path source는 편집 가능한 개발 입력이다.

새 그래프의 모든 immutable snapshot은 lock 교체 전에 확보·검증한다. 논리적 트랜잭션은 lock 원자 교체 성공 시 확정된다. 그 뒤 출력 실패나 프로세스 중단이 있어도 확정된 그래프는 유지되지만 CLI 성공 종료나 성공 메시지는 보장하지 않는다. 교체 전 실패는 기존 lock/source를 보존하고 후보 캐시는 미사용으로 남을 수 있다.

Workspace lock은 lock 그래프 및 source snapshot 확보·변경·게시 구간에만 적용한다. 검증된 immutable snapshot을 사용하는 빌드/분석은 lock을 점유하지 않고 병렬 진행할 수 있다. 사용 중인 snapshot은 변경/삭제하지 않는다. 안전한 프로세스 간 수명 관리와 삭제 조건을 증명하지 못하면 자동 garbage collection을 구현하지 않는다.

`pkg add/remove`는 매니페스트와 lock을 각자 atomic replace해도 두 파일 사이의 crash atomicity는 제공하지 않는다. 정상적으로 감지된 오류에서는 후보 manifest를 확정 전에 보류하고 old manifest/lock을 보존한다. crash가 두 교체 사이에 발생하면 startup에서 명시적 transaction marker 또는 recovery journal을 확인한다. marker/journal이 남아 있으면 `TRANSACTION_INCOMPLETE` 진단을 내고 복구한다. 활성화되기 전에 중단된 저널과 커밋 뒤 남은 저널은 복구에 쓰지 않으며, 다음 `pkg add/remove`가 workspace lock을 얻은 상태에서 정리한다. fingerprint 불일치만으로는 이 진단을 내지 않으며 일반 매니페스트 편집은 `LOCK_OUT_OF_DATE`로 처리한다. 정상 오류에서 두 번째 교체가 실패하면 첫 파일 교체를 backup에서 원복하고 원복 성공 여부를 확인한다. 원복도 실패하면 recovery marker를 남기고 `TRANSACTION_INCOMPLETE`를 반환한다. 기존 lock을 history/journal backup에서 검증 복구하거나, old/new 두 상태 중 온전한 pair를 복구할 수 없으면 명시적 `pkg lock`으로 조정하도록 안내한다. 완전한 multi-file transaction은 이 RFC가 보장하지 않는다.

POSIX는 같은 파일시스템 임시 파일, flush/fsync, atomic rename 및 directory fsync를 사용한다. Windows는 같은 볼륨과 `ReplaceFileW` 또는 동등 API를 사용하고 제한 재시도 후 실패한다. 삭제 후 rename fallback은 금지하며 atomic replace 미지원이면 기존 lock을 보존하고 실패한다. crash 뒤 최종 lock 경로는 완전한 old 또는 new lock이어야 한다. 다운로드된 객체 정리는 요구하지 않는다.

### CLI 결과 및 모드

출력은 기존 CLI 오류 스타일을 따른다. 성공 시 `Updated`, `Unchanged`, `Pinned`, `Skipped (path)` 상태와 이름, 기존/새 SHA 앞부분을 표시하고, 전이 패키지 추가·제거 및 lock 갱신 여부를 요약한다. 필요한 경우 인증 정보가 제거된 URL만 진단에 출력한다. 원격 실패, 존재하지 않는 패키지, 충돌, 무결성 실패를 구분한다.

`--locked`는 일반 CLI와 `pkg lock`에서 lock 변경 필요 시 오류/무기록이다. `--offline`은 캐시에 없는 SHA를 가져오지 않으며 소스 없으면 오류다. update와 offline, update와 locked는 상호 배타다. `--frozen`은 `--locked --offline`과 완전히 동일한 의미로 확정한다. dry-run은 원격 조회와 private candidate 확보를 허용하나 lock 및 published snapshot은 보존한다.

### 도구 및 캐시 무효화

CLI, compiler, test runner, doc, LSP, MCP는 같은 `ResolvedWorkspace` 계약을 사용한다. LSP/MCP는 lock이 없거나 오래되었거나 cache에 필요한 snapshot이 없으면 외부 패키지를 임의 선택하지 않는다. lock된 cache snapshot을 쓸 수 있는 분석만 수행하고, 나머지 import/type 분석은 제한하거나 unresolved-dependency 진단을 낸다. LSP/MCP는 lock을 생성·수정하거나 네트워크에 접근하지 않는다. 패키지의 lock ID(소스 종류, 정규 출처, 전체 커밋 또는 path 선언)와 내용 체크섬, 그래프 엣지가 컴파일/분석 캐시 키의 입력이다. 변경된 패키지와 역방향 의존 분석만 무효화하고, 나머지는 유지한다. 장시간 도구는 lock/그래프 스냅샷을 고정하고 파일 변경을 감지하면 다음 분석 경계에서 새 스냅샷으로 전환한다.

### 보안

해석/update는 패키지 코드를 실행하지 않는다. Git은 argv 호출, 셸 삽입 금지다. HTTPS/SSH만 원격 허용, `file`은 명시 로컬 개발/fixture만 허용한다. `ext`, `git`, `http`, arbitrary helper 및 remote rewrite는 거부한다. system/global/local Git config 및 environment variable 기반 config 주입을 차단한다. 격리 config와 허용 목록 기반 환경만 Git에 전달하고, 외부 helper와 remote rewrite를 무력화한다. SSH host key 검증과 HTTPS certificate 검증을 비활성화하지 않는다. SSH agent 등 자격증명은 승인된 credential channel로만 사용한다. hooks 경로를 비실행 디렉터리로 강제한다. checkout/smudge/clean filter, hooks, submodule, Git LFS는 지원하지 않고 감지 시 오류다. symlink는 기본 거부, tree 경로는 package root 내부만 허용하며 traversal/절대경로 우회를 차단한다. 인증 정보가 제거된 URL만 필요한 진단에 출력한다. Git stderr를 포함한 모든 진단은 알려진 credential/token을 redaction한 뒤 출력한다. credential은 argv나 일반 환경 변수에 싣지 않는다. Git SHA와 source digest는 신뢰성이나 안전을 보장하지 않는다.

## Compatibility

기존 `Avocet.toml` 문법은 유지한다. 기존 lock v1은 SHA를 복구할 수 있으면 기존 선택을 보존해 migration한다. SHA를 복구할 수 없는 가변 Git ref는 `pkg update`로 원격 최신 SHA를 명시적으로 선택한 뒤 lock하는 복구를 요구한다. 고정 tag/rev는 tag/rev가 가리키는 SHA가 원래 잠금 SHA였음을 검증할 수 있을 때만 복구한다. 이동한 tag나 다른 SHA를 암묵적으로 수용하지 않으며, 검증할 수 없으면 사용자에게 ref를 명시적으로 변경하거나 의존성을 교체하도록 진단한다. 마이그레이션은 자동 최신화를 하지 않는다. 이전 CLI가 새 lock을 읽지 못하는 경우의 최소 버전 정책을 lock 형식 버전과 함께 문서화한다.

기존 `.avocet/deps/<name>`은 검증된 lock SHA를 commit별 immutable snapshot으로 가져올 때만 재사용한다. mutable name checkout을 빌드에 직접 노출하지 않는다. 현재 [패키지 관리자 설계](../design/tooling/package-manager.md)의 LF 정규화 checksum 및 오프라인 언어 서버 계약은 구현 현황을 기술하며, 본 Accepted RFC의 Git blob 원본 바이트/source snapshot 검증 계약과 다르다. 구현 단계에서 설계 문서와 구현을 이 RFC에 맞춰 함께 갱신해야 하며, 아직 구현 완료로 간주하지 않는다. 의존성 소스 선택은 안정화되지만 플랫폼/컴파일러 등 빌드 입력이 고정되지 않으므로 바이너리 완전 재현성은 이 RFC 범위 밖이다.

## Alternatives

| 대안 | 복잡도 | 재현성/안전성 | 성능/호환성 | 판단 |
| --- | --- | --- | --- | --- |
| 캐시 삭제 후 전체 clone | 낮음 | lock 입력이 아니면 재현 불가, 실패 시 캐시 손실 | 네트워크/디스크 비용 큼, 현 구조와 호환 | 개발 임시 우회로만 가능, 채택하지 않음 |
| 기존 checkout에서 fetch/checkout | 낮음 | lock 우선 정책 없이는 빌드가 원격에 좌우됨 | 저장소 재사용, 이름 충돌은 남음 | 구현 수단으로 활용하되 단독 정책으로는 기각 |
| lock 기반 해석 + 명시적 update | 중간 | 동일 lock으로 동일 소스, 빌드 중 최신화 방지 | 기존 크레이트 확장 가능 | 채택 권고 |
| 저장소 캐시와 커밋별 checkout 분리 | 중간~높음 | 동시/다중 커밋 보존에 유리 | 저장소 공유와 재사용 개선, 마이그레이션 필요 | 커밋별 immutable snapshot은 필수, 물리 구조만 구현 선택 |
| Cargo급 범용 패키지 관리자 즉시 도입 | 매우 높음 | 기능 충분히 설계하면 강함 | registry, semver, 다중 버전 등 현재 요구 밖 | 과도하므로 기각 |

Go Modules 및 uv의 lock 기반 재현 원칙, Cargo의 명시적 update 개념을 참고하되 그들의 registry/버전 생태계를 그대로 이식하지 않는다.

## Implementation Plan

1. 현재 lock v1, 소스 체크섬, resolver 호출자 및 기존 add/remove 동작을 코드/테스트로 확정한다.
2. workspace lock, 원자적 lock 교체, recovery journal/marker와 startup 장애 복구 기반을 구현한다.
3. lock v2 parser, declaration fingerprint, v1 migration 및 공통 lock-first resolver를 구현한다.
4. 프로젝트 내부 저장소 객체 cache와 commit별 immutable snapshot 확보·검증·격리·수명 보호를 구현한다.
5. 일반 CLI lock 조정, `pkg lock --check`, `--locked`, `--offline`, `--frozen`, add/remove 복구 처리를 구현한다.
6. 전체/선택 update 및 dry-run을 구현하고 결과/진단을 문서화한다.
7. LSP/MCP 제한 분석과 immutable snapshot 연동, build input fingerprint 기반 cache invalidation을 구현한다.
8. 전역 공유 cache, 파일 중복 제거, partial clone, 병렬 fetch 및 그 밖의 물리 저장소 최적화는 후속 성능 작업으로 수행한다.

## Unresolved Questions

핵심 설계 결정은 모두 확정했다. 위에 적은 논리적 cache 분리와 snapshot 식별을 유지하는 범위에서만 실제 경로 배치/내부 자료 구조를 구현 단계에서 선택한다. cache 최적화는 재현성, 무결성, 원자성 및 동시성 계약을 약화할 수 없다.

## Verification

테스트는 외부 네트워크 대신 임시 로컬 Git 저장소와 fixture를 사용한다.

- 최초 Git resolve/lock, 기존 lock 빌드, lock 손상·미지원 버전·manifest 변경 처리
- path 소스 편집 및 전이 path manifest 변경이 무결성 오류가 아닌 fingerprint/cache invalidation인지 확인
- 바이너리 파일 원본 바이트 보존 및 OS/Git checkout 줄바꿈 설정 차이에서 source digest 일치
- Git source digest의 파일 집합이 OS/빌드 타깃에 독립적이고 target-specific 입력은 build input fingerprint에만 반영되는지 확인
- path 소스 편집 후 `--locked` 빌드 성공
- lock 없는 일반 CLI 실행과 LSP/MCP 분석 중 update 부재 확인
- LSP/MCP lock 누락 및 cache miss에서 제한 분석과 확정되지 않은 dependency 진단 확인
- 원격 branch 변경 뒤 일반 빌드가 기존 SHA를 쓰고 update만 SHA를 바꾸는지 확인
- 전체 및 단일/복수 선택 update, 기본 브랜치, branch, tag, rev, path 정책 확인
- cache 삭제/새 checkout/다른 지원 플랫폼에서도 lock SHA와 그래프가 같은지 확인
- lock 결정적 직렬화, dry-run의 lock 불변, `--locked`와 `--offline` 계약 확인
- 전이 의존성 추가/제거, 순환, 이름/출처 충돌, 미존재 선택의 진단 확인
- fetch, 인증, 브랜치 삭제, force-push, tag 이동, 잠금 SHA 유실, 체크섬 불일치 실패 확인
- update 중단, lock 기록 실패, 동시 빌드/update에서 기존 lock 및 빌드 가능성 보존 확인
- pkg add/remove 두 파일 교체 사이 프로세스 중단 감지와 복구 확인
- 동시 빌드/update old/new snapshot 격리, 빌드 중 update 완료 후 기존 snapshot 유지 및 사용 중 snapshot 수명 확인
- 불충분한 프로세스 간 수명 증거 아래 자동 garbage collection을 수행하지 않는지 확인
- 공유 전이 update의 비선택 SHA 유지 및 충돌 오류, 같은 저장소/ref candidate SHA 일치 확인
- dry-run 전후 lock 및 published snapshot 바이트 불변 확인
- 비 `.avo` build input 무결성, 외부 filter/hook/helper 차단 확인
- atomic replace 전후 프로세스 중단 및 POSIX/Windows old-or-new 완전성 확인
- warm cache 일반 빌드와 `pkg lock --check`의 네트워크 접근 없음 확인
- 전이 package cache miss 상태에서 `pkg lock --check`가 성공하지 않고 검증 상태를 구분하는지 확인
- Git stderr 인증 정보 redaction 확인
- `--frozen`과 `--locked --offline` 동작 일치
- `pkg add`/`remove` 실패 후 기존 manifest/lock 보존 확인
- CLI/compiler/test/doc/LSP/MCP의 동일 그래프, 변경 패키지 캐시 무효화 및 미변경 패키지 캐시 유지 확인
- Git 인자 삽입, 인증 정보 제거 URL 출력, Git stderr credential redaction, 경로 탈출, symlink 및 cache 손상 사례 확인
- canonical Git tree/blob digest와 실제 snapshot 파일 변조를 각각 탐지하고 compiler/LSP/MCP 입력 일치 확인
- transaction marker/journal이 있을 때만 `TRANSACTION_INCOMPLETE`, 일반 manifest 편집은 `LOCK_OUT_OF_DATE` 확인
- v1 가변 ref 및 고정 tag/rev의 SHA 복구 절차와 이동 tag의 암묵 수용 차단 확인
- lock 원자 교체 성공 뒤 CLI 출력 실패에서도 새 그래프가 유지되고 종료 상태는 성공 보장과 분리되는지 확인
- `pkg lock --check --verify-sources`의 네트워크 차단 및 source cache miss 실패 확인
- `avocet pkg tree`, 기존 manifest/lock fixture와 모든 백엔드의 package resolution 회귀 확인

이 RFC의 Accepted 상태는 설계 승인만 뜻하며 구현 완료를 뜻하지 않는다. 구현 PR에서는 실제 CLI 명령, 좁은 회귀 테스트 및 문서 검사를 수행하고 결과를 보고한다.
