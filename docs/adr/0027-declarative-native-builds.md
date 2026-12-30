---
title: 패키지의 C 소스는 선언형으로 소스 밖에서 빌드한다
id: ADR-0027
type: adr
status: active
implementation: partial
since: v0.1.8
last-reviewed: 2026-12-31
related: [RFC-0024, RFC-0029, DESIGN-TOOL-001, DESIGN-TOOL-005, DESIGN-TOOL-006]
---

# ADR-0027: 패키지의 C 소스는 선언형으로 소스 밖에서 빌드한다

> **일부 변경됨 (2026-12-31):** 결정 7의 캐시 정리와 "path 패키지를 자주 고치면 캐시가 쌓인다"는 더 이상 맞지 않는다. 라이브러리마다 마지막 결과 하나만 남긴다. 이유는 [네이티브 빌드 설계](../design/tooling/native-build.md#디스크-배치)에 있다. 결정 4에서 제외한 C++는 [ADR-0035](0035-cpp-in-native-builds.md)에 따라 지원한다. 나머지 결정은 그대로 유효하다.

## Context

`[native]`는 이미 만들어진 라이브러리만 참조한다. C 소스만 배포하는 Git 패키지는 라이브러리가 없으면 경로 오류로, 스냅샷 안에서 만들면 `SOURCE_INTEGRITY`로 실패한다. `terminal` 패키지가 실제로 두 경우에 모두 걸렸다.

무결성 검사를 완화하지 않으면서 네이티브 산출물을 만들고, 저장하고, 연결하는 책임을 정해야 했다. [RFC-0029](../rfcs/0029-native-build-support.md)가 제안과 논의를 담고 있다.

## Decision

1. **선언형 빌드:** 패키지는 `[[native.build]]`에 소스와 제한된 설정만 적고, Avocet이 컴파일러를 직접 호출한다. 패키지의 스크립트와 임의 옵션은 받지 않는다.
2. **소스와 산출물 분리:** 산출물은 작업 공간의 `.avocet/build/native/`에 둔다. RFC-0024의 스냅샷 검사에는 예외를 두지 않는다.
3. **`avocet build`의 의미:** 패키지의 빌드 가능한 구성 요소를 모두 빌드하는 명령으로 정의한다. 라이브러리 패키지도 C 소스를 빌드한다. `run`과 `test`도 빌드하며 `check`, `doc`, LSP, MCP는 빌드하지 않는다.
4. **첫 범위:** Windows MSVC와 Linux GNU 호스트의 C 공유 라이브러리만 지원한다. 정적 라이브러리, C++, macOS, 크로스 컴파일은 명시적 오류로 거부한다.
5. **Windows C 런타임:** Debug와 Release 모두 `/MD`를 쓴다. 재배포 가능 패키지 설치는 배포자가 맡는다.
6. **Windows 도구 체인:** 일반 셸에서도 Visual Studio와 Windows SDK를 자동으로 찾는다. `PATH`의 `cl.exe`와 `vcvarsall.bat`는 쓰지 않는다.
7. **캐시 정리:** 자동으로 정리하지 않는다.

## Alternatives

- **무결성 검사 예외:** 변경은 작지만 검증하지 않은 라이브러리가 연결되고 실행될 수 있다.
- **빌드 스크립트와 외부 빌드 시스템:** 표현력은 높지만 의존성이 빌드 중 임의 코드를 실행하고 입력을 추적하기 어렵다.
- **플랫폼별 바이너리 커밋만 지원:** 현재도 가능하지만 저장소가 커지고 소스와의 일치를 확인하기 어렵다. 선택지로는 유지한다.
- **`/MT`:** Avocet 실행 파일이 이미 동적 런타임을 쓰므로 배포 요구가 줄지 않고, 라이브러리마다 힙과 런타임 상태가 나뉜다.
- **라이브러리 패키지의 `build`에서 C 빌드 생략:** 빠르지만 패키지 작성자가 C 오류를 늦게 발견한다.

전체 비교는 [RFC-0029](../rfcs/0029-native-build-support.md#alternatives)에 있다.

## Consequences

- **얻는 것:** C 소스를 포함한 Git 패키지를 추가 작업 없이 쓸 수 있고, 스냅샷 계약이 유지된다. 이후의 정적 라이브러리와 C++도 같은 절차에 추가할 수 있다.
- **치르는 비용:** 사용자에게 C 도구 체인이 필요하다. Avocet은 플랫폼별 도구 탐색, 컴파일 옵션, 헤더 추적, 캐시를 유지해야 한다. path 패키지를 자주 고치면 캐시가 쌓인다.
- **제약:** 이전 Avocet은 `[[native.build]]`가 있는 매니페스트를 거부한다. 설정으로 표현할 수 없는 복잡한 C 프로젝트는 계속 사전 빌드 라이브러리를 써야 한다.
- **재검토 조건:** 실제 패키지가 코드 생성이나 외부 빌드 시스템을 필요로 하거나, 캐시 크기가 문제가 되거나, Avocet 런타임의 Windows CRT 설정이 바뀌면 다시 검토한다.

## Related Documents

- [RFC-0029](../rfcs/0029-native-build-support.md) · [RFC-0024](../rfcs/0024-package-resolution-and-update.md)
- [네이티브 빌드 설계](../design/tooling/native-build.md) · [패키지 관리자](../design/tooling/package-manager.md) · [작업 공간 빌드 캐시](../design/tooling/workspace-build-cache.md)
