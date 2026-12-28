# Avocet 문서 안내

문서는 작성 시점이 아니라 **답하는 질문**에 따라 폴더를 나눈다. 찾는 내용의 질문을 먼저 고르면 폴더가 정해지고, 파일 이름이 주제를 나타낸다. 작성 규칙은 [문서 관리 정책](documentation-policy.md)에 있다.

## 폴더

| 폴더 | 답하는 질문 | 시작 문서 |
| --- | --- | --- |
| [`spec/`](spec/README.md) | Avocet은 무엇을 보장하는가? | [압축 명세](spec/avocet-spec.ko.md), [문법](spec/grammar-ebnf.md), [매니페스트 표준](spec/package-manifest.ko.md) |
| [`architecture/`](architecture/README.md) | 시스템은 어떻게 구성되는가? | [전체 구조](architecture/system-overview.md) |
| [`design/`](design/README.md) | 각 기능은 내부에서 어떻게 구현되는가? | [설계 목록](design/README.md) |
| [`rfcs/`](rfcs/README.md) | 무엇을 바꾸자고 제안했는가? | [RFC 목록](rfcs/README.md) |
| [`adr/`](adr/README.md) | 왜 그렇게 결정했는가? | [결정 목록](adr/README.md) |
| [`roadmap/`](roadmap/README.md) | 무엇을 언제 개발하는가? | [버전별 로드맵](roadmap/roadmap-1.md) |
| [`hotfix/`](hotfix/README.md) | 긴급 수정의 범위와 완료 조건은 무엇인가? | [Hotfix 계획 안내와 템플릿](hotfix/README.md) |
| [`refactoring/`](refactoring/README.md) | Rust 모듈은 어디에 있고 얼마나 큰가? | [Rust 모듈 목록](refactoring/module-list.md) |
| [`guides/`](guides/README.md) | 어떻게 사용하고 기여하는가? | [설치](guides/installation.md), [튜토리얼](guides/tutorials/README.md) |
| [`reference/`](reference/README.md) | 명령, 진단, 타깃의 정확한 정보는? | [CLI](reference/cli.md), [진단 코드](reference/diagnostics.md) |
| [`quality/`](quality/README.md) | 무엇을 만족해야 완성인가? | [릴리스 기준](quality/release-criteria.md) |
| [`reports/`](reports/README.md) | 실제로 무엇을 검증하고 측정했는가? | [0.1.1 릴리스 게이트](reports/release-validation/v0.1.1-release-gate.md) |
| [`/examples/`](../examples/README.md) | 실행할 수 있는 예제는? | [예제 목록](../examples/README.md) |
| [`templates/`](templates/README.md) | 새 문서는 어떤 형식으로 쓰는가? | [설계 문서 템플릿](templates/design.md) |
| [`archive/`](archive/README.md) | 과거에는 어떻게 진행했는가? | [보관 문서 목록](archive/README.md) |

루트의 [비전](vision.md)은 프로젝트가 추구하는 목표와 원칙을 설명한다.

## 목적별 읽는 순서

| 목적 | 순서 |
| --- | --- |
| Avocet을 처음 사용한다 | [설치](guides/installation.md) → [튜토리얼](guides/tutorials/README.md) → [압축 명세](spec/avocet-spec.ko.md) |
| 컴파일러를 수정한다 | [개발 환경](guides/contributing/development-setup.md) → [컴파일러 구조](architecture/compiler.md) → 해당 [설계 문서](design/README.md) → [테스트 전략](quality/testing-strategy.md) |
| 메모리 동작을 이해한다 | [메모리 관리 구조](architecture/memory-management.md) → [Perceus](design/memory/perceus.md) → [객체 배치](design/memory/object-layout.md) |
| 백엔드에 타입이나 연산을 추가한다 | [Value Layout](design/memory/value-layout.md) → [값 표현](design/codegen/value-representation.md) → [ABI 하강](design/codegen/abi-lowering.md) → [백엔드 일치 기준](quality/backend-parity.md) |
| 남은 작업을 고른다 | [로드맵](roadmap/roadmap-1.md) → [minor별 마일스톤](roadmap/milestone-0.1.md) → [백로그](roadmap/backlog.md) → [기술 부채](roadmap/technical-debt.md) |
