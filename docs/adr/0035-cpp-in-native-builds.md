---
title: 네이티브 빌드의 C++는 공유 런타임에 연결하고 C 소스와 함께 빌드한다
id: ADR-0035
type: adr
status: active
implementation: complete
since: v0.1.8
last-reviewed: 2026-12-31
related: [RFC-0029, ADR-0027, DESIGN-TOOL-006]
---

# ADR-0035: 네이티브 빌드의 C++는 공유 런타임에 연결하고 C 소스와 함께 빌드한다

## Context

[RFC-0029](../rfcs/0029-native-build-support.md#구현-순서)는 C++를 3단계로 미루고, 그 전에 C++ 런타임을 연결하는 규칙을 정하도록 했다. [ADR-0027](0027-declarative-native-builds.md)의 첫 범위도 C++를 제외했다.

`gui` 패키지의 네이티브 계층처럼 C와 C++ 소스가 서로 호출하며 한 라이브러리를 이루는 경우도 있어, 두 언어를 섞는 방법도 정해야 했다.

## Decision

1. **런타임:** Debug와 Release 모두 공유 C++ 런타임을 쓴다. Windows는 C와 같은 `/MD`이고, Linux는 C++ 컴파일러로 링크해 `libstdc++.so`를 쓴다.
2. **소스:** `language = "cpp"` 항목은 `.cpp`, `.cc`, `.cxx`와 `.c`를 함께 받는다. 언어는 확장자로 정하고 `.c`는 C11로 컴파일한다.
3. **표준:** `c++17`(기본값)과 `c++20`을 지원한다. MSVC에는 다른 컴파일러와 같은 뜻이 되도록 `/permissive-`와 `/Zc:__cplusplus`를 붙인다.
4. **예외:** 라이브러리 안에서 쓸 수 있다. Avocet이 호출한 함수 밖으로 나가는 예외의 동작은 정의하지 않는다.
5. **Linux 컴파일러:** `AVOCET_CXX`, 없으면 `c++`를 쓴다. C++ 항목이 없으면 찾지 않는다.

## Alternatives

| 대안 | 선택하지 않은 이유 |
| --- | --- |
| C++ 런타임을 정적으로 연결한다(`/MT`, `-static-libstdc++`) | 배포할 파일이 줄지만 라이브러리마다 런타임 상태가 따로 생기고, Avocet 실행 파일은 여전히 동적 C 런타임이 필요하다. |
| C++ 항목에 `.c`를 넣지 못하게 한다 | 규칙은 단순하지만, 서로 호출하는 C와 C++ 코드를 공유 라이브러리 하나로 만들 수 없다. |
| C 소스의 표준을 정하는 키를 더한다 | 필요한 패키지가 확인되지 않았다. 나중에 더해도 기존 선언이 깨지지 않는다. |
| `AVOCET_CC`에서 C++ 컴파일러의 이름을 짐작한다 | `gcc-13`, `clang`, 감싼 스크립트처럼 이름의 규칙이 달라 잘못 고를 수 있다. |
| 예외를 끈다(`-fno-exceptions`) | 표준 라이브러리와 많은 C++ 코드가 예외를 쓴다. |

## Consequences

- C++만 쓰거나 C와 섞어 쓰는 패키지도 빌드 스크립트 없이 Git 의존성으로 배포할 수 있다.
- Linux에서 만든 프로그램은 빌드한 컴퓨터보다 오래된 `libstdc++`에서 실행되지 않을 수 있다.
- 외부 라이브러리를 내려받거나 찾는 기능, 빌드 중 코드 생성, 파일마다 다른 옵션은 없다. 이런 것이 필요한 패키지는 계속 [`[native]`](../spec/package-manifest.ko.md#5-native)로 미리 만든 라이브러리를 연결한다. `gui`도 여기에 해당한다.
- 배포 대상 Linux의 `libstdc++` 차이가 실제 문제가 되면 정적 연결을 다시 검토한다.

## Related Documents

[RFC-0029](../rfcs/0029-native-build-support.md) · [ADR-0027](0027-declarative-native-builds.md) · [네이티브 빌드 설계](../design/tooling/native-build.md) · [매니페스트 표준](../spec/package-manifest.ko.md#6-nativebuild)
