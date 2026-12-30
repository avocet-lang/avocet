---
title: Git 의존성은 버전 태그로 고르고 잠긴 커밋으로 고정한다
id: ADR-0034
type: adr
status: active
implementation: partial
since: v0.1.8
last-reviewed: 2026-12-30
related: [RFC-0024, RFC-0029, RFC-0032, ADR-0027, DESIGN-TOOL-001]
---

# ADR-0034: Git 의존성은 버전 태그로 고르고 잠긴 커밋으로 고정한다

## Context

`git`만 적은 의존성은 기본 브랜치의 커밋을 썼으므로 어떤 배포판을 쓰는지 알기 어려웠다. 캐시는 Git 저장소와 스냅샷에 같은 소스를 두 번 저장했고, 소스 검증에 저장소가 필요해 `--offline`과 `--frozen`은 스냅샷이 바뀌어도 알지 못했다.

## Decision

- Git 의존성은 버전 형식의 태그만 사용한다. `branch`와 `rev`는 오류다.
- `Avocet.lock`에 태그와 전체 커밋 ID를 기록하고, 빌드는 잠긴 커밋만 쓴다. 옮겨진 태그는 `avocet pkg update <NAME>`으로만 받아들인다.
- 소스는 `snapshots/<이름>@<태그>/` 한 곳에 두고 Git 저장소는 남기지 않는다. 검증은 스냅샷과 메타데이터만으로 한다.

세부 규칙은 [RFC-0032](../rfcs/0032-tag-based-git-dependencies.md)에, 내부 구조는 [패키지 관리자 설계](../design/tooling/package-manager.md#git-의존성)에 있다.

## Alternatives

| 대안 | 선택하지 않은 이유 |
| --- | --- |
| `branch`와 `rev`를 명시한 경우 허용한다 | 버전 없는 소스와 별도 이름 규칙이 필요하다. `path`와 시험판 태그로 대신할 수 있다. |
| 빌드할 때 옮겨진 태그를 자동으로 반영한다 | 새 커밋을 검증할 기준이 없고, 같은 잠금 파일의 빌드 결과가 시점에 따라 달라진다. |
| 폴더 이름에 커밋을 넣는다 | 교체용 파일 잠금이 필요 없지만 이름을 읽기 어렵다. 태그만 허용하면 이름이 겹치는 일은 드물다. |
| Git 저장소를 캐시에 유지한다 | 갱신할 때 차이만 받을 수 있지만 소스를 중복 저장하고 오프라인에서 검증하지 못한다. |

## Consequences

- 스냅샷의 경로와 잠금 파일에서 사용 중인 배포판을 바로 알 수 있고, 오프라인에서도 소스를 검증한다.
- 기존 `branch`·`rev` 선언과 태그가 없는 저장소는 더 이상 쓸 수 없다.
- 스냅샷 안에서 `build.bat`을 실행하는 패키지는 쓸 수 없다. C 소스는 [ADR-0027](0027-declarative-native-builds.md)의 선언형 빌드로 만든다. 두 변경은 같은 릴리스에 배포한다.
- 같은 태그의 스냅샷을 교체할 수 있으므로, 소스를 읽는 프로세스는 공유 파일 잠금을 유지해야 한다.
- 태그를 만들 수 없는 저장소를 의존성으로 써야 하는 요구가 생기면 `rev`를 다시 검토한다.

## Related Documents

[RFC-0032](../rfcs/0032-tag-based-git-dependencies.md) · [RFC-0024](../rfcs/0024-package-resolution-and-update.md) · [패키지 관리자 설계](../design/tooling/package-manager.md) · [매니페스트 표준](../spec/package-manifest.ko.md)
