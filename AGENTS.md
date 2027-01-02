# AGENTS.md

이 파일은 프로젝트에 기여하는 에이전트들이 준수해야 하는 작업 규칙을 정의한다.

## 코딩 전 먼저 생각하기 (Think Before Coding)

* `README.md`에 기술된 프로젝트 목표를 존중하라.
* 요구사항을 혼자서 무작정 짐작하지 마라.
* 요구사항, 의도 또는 예상되는 동작이 모호할 때는 구현하기 전에 반드시 질문하라.
* 아키텍처, UX, 데이터 흐름, 모델 동작, 파일 레이아웃 또는 테스트에 실질적인 영향을 미칠 수 있는 트레이드오프(Trade-off)가 있다면 코딩 전에 먼저 제시하라.
* 혼란스럽거나 불확실한 부분을 숨기지 마라.
* 합리적인 가정을 바탕으로 작업을 진행할 때는 최종 보고서에 해당 가정을 명시적으로 기술하라.

## 목표 지향적 실행 (Goal-Driven Execution)

* 실질적인 변경을 시작하기 전에, 명확하고 검증 가능한 성공 목표를 정의하라.
* 가장 좁은 범위의 유용한 검증을 최우선으로 하라.
* 빌드 또는 런타임 오류를 수정할 때는 가능한 한 사용자가 실행하는 실제 스크립트나 명령어로 검증하라.
* 환경적 제약으로 인해 검증이 막힌 경우, 무엇이 차단되었고 어떤 부분이 미검증 상태로 남았는지 정확히 명시하라.
* 한계점과 근거를 명확히 표시하지 않은 채 임시 플레이스홀더(Placeholder) 구현을 도입하지 마라.
* 플랫폼 전용 의존성이 다른 타겟에서 작동하지 않는 경우, 해당 제약 조건을 문서화하고 프로젝트가 계속 빌드 가능한 상태를 유지하는 구현 방식을 선택하라.

## 문서 정책 (Documentation Policy)

* 문서 안내는 [`docs/README.md`](docs/README.md), 전체 규칙은 [`docs/documentation-policy.md`](docs/documentation-policy.md)에 있다.
* 구현하기 전에 관련 명세(`docs/spec/`)와 설계(`docs/design/`)를 읽어라. 변경으로 내용이 달라지면 같은 커밋에서 고쳐라.
* 새 문서는 질문에 맞는 폴더에 두고, 이름만으로 내용을 알 수 있게 하라. `docs/templates/`의 형식을 사용하고 폴더의 `README.md`에 추가하라.
* 문서를 바꾸면 `python tools/check-docs.py`를 실행하라.

| 원칙 | 적용 |
| --- | --- |
| Single Source of Truth | 같은 규칙을 두 문서에 정의하지 않는다. 한 곳에 쓰고 나머지는 링크한다. |
| Specification First | 언어 의미론을 바꾸는 변경은 영문·한국어 명세를 함께 고친다. |
| Design First | 주요 내부 구조를 바꾸기 전에 관련 설계 문서를 검토하고 고친다. |
| Traceability | 설계 문서에 명세, 소스, 테스트 링크를 둔다. |
| No Implicit Changes | 명세나 설계와 어긋나는 변경을 설명 없이 넣지 않는다. |
| Backend Consistency | 공통 의미론과 내부 계약을 관련된 모든 백엔드에 적용한다. |
| Documentation as Code | 문서는 코드와 같은 커밋과 리뷰로 관리하고 CI에서 검사한다. |
| Evidence-based Status | 테스트나 보고서 없이 `complete`나 `verified`로 바꾸지 않는다. |
| No Design in Milestones | 마일스톤에 새 설계를 정의하지 않고 설계 문서를 링크한다. |
| Conflict Resolution | 명세, 설계, 구현이 다르면 어느 쪽이 맞는지 밝히고 고치거나 [기술 부채](docs/roadmap/technical-debt.md)에 기록한다. |

## 일정·이슈 관리 (GitHub Projects & Issues)

* 마일스톤·주별 작업(job/schedule)과 hotfix·결함·백로그 이슈의 단일 원본은 GitHub([Avocet Development (Project #2)](https://github.com/orgs/avocet-lang/projects/2), [Issues](https://github.com/avocet-lang/avocet/issues), [Milestones](https://github.com/avocet-lang/avocet/milestones))다.
* **마일스톤·일정 작업:** `roadmap` 라벨과 해당 버전 Milestone(`v0.1.8`, `v0.1.9`, `v0.2.0`, `v1.0.0` 등)을 지정해 GitHub Issue 및 Project #2에서 관리한다.
* **Hotfix·결함·백로그·기술 부채 이슈:** 유형에 따라 `hotfix`(+ 등급 라벨 `P0`~`P5`, `on-hold`), `backlog`(+ 필요 시 `needs-decision`), `tech-debt` 라벨을 지정해 GitHub Issue 및 Project #2에서 관리한다.
* **저장소 문서와의 관계:** [`docs/roadmap/`](docs/roadmap/README.md)의 기존 주별 일정·[`backlog.md`](docs/roadmap/backlog.md)·[`technical-debt.md`](docs/roadmap/technical-debt.md)와 [`docs/hotfix/`](docs/hotfix/README.md)(`completed/` 포함) 문서는 과거 이력 아카이브로 유지한다. 새 일정 작업, hotfix, 백로그, 기술 부채를 저장소에 별도 마크다운 파일로 추가하지 말고 GitHub Issues·Projects에 등록하라(명세·설계·RFC·ADR·검증 보고서·릴리스 문서는 기존대로 `docs/`에서 관리한다).
* 작업을 시작하거나 검증 완료 후 마감할 때는 해당 GitHub Issue 상태(Open/Closed)와 Project #2의 `Status`(`Todo` / `In progress` / `Done`)를 증거 기반으로 함께 갱신하라.

## 커밋 메시지 규칙 (Commit Message Rules)

* 커밋 메시지는 명확한 영어로 작성하라.
* 명령형 단어로 시작하는 제목 줄(Subject line)을 사용하라.
* `fix stuff`, `update code`, `changes`와 같이 모호한 제목은 피하라.
* 제목은 간결하게 유지하고 실제 변경 사항을 구체적으로 나타내되 전체 메시지 분량은 20줄을 넘기지 마라.
* 가급적 저장소에 이미 확립된 스타일을 따르라:

```text
Add desktop fallback runner and fix activation exit code

- return success explicitly from `bin/activate.bat` so launcher scripts do not
  treat successful activation as a failure
- replace Android-only Desktop LiteRT usage with a JVM-safe fallback runner so
  `app-desktop` can compile and run
- keep model-file existence checks so missing Desktop assets still fail fast
```

* 필요한 경우, 제목 뒤에 변경된 내용, 변경 이유, 중요한 제약 조건이나 호환성 노트 등을 설명하는 짧은 글머리 기호를 추가하라.
* 커밋 메시지는 의도했던 계획이 아니라 실제 스테이지(stage)에 반영된 차이점(diff)과 일치해야 한다.

## 핵심 개발 원칙

1. **설계 우선:** 구현에 앞서 전체 아키텍처와 관련 구성 요소에 미치는 영향을 분석한다.
2. **근본적인 문제 해결:** 증상만 해결하는 임시방편보다 구조적 원인을 제거하는 해결책을 선택한다.
3. **완전한 기능 구현:** 부분적인 지원이나 특정 사례만 통과하는 구현을 지양하고, 명세에 정의된 동작을 충실히 지원한다.
4. **정확성과 안정성:** 모든 변경에 대해 정상 동작, 오류 처리, 경계 조건 및 회귀 테스트를 검증한다.
5. **성능 최적화:** 측정 가능한 근거를 바탕으로 최적화하며, 성능 개선을 위해 정확성이나 설계 일관성을 희생하지 않는다.
6. **유지보수성:** 불필요한 복잡성, 중복 코드 및 기술 부채를 줄이고 장기적인 확장성을 확보한다.

## 작업 수행 지침

새로운 기능을 개발하거나 기존 코드를 수정할 때 다음 기준을 적용한다.

* 기존 구현을 무조건 유지하지 말고, 설계상 결함이 발견되면 구조적인 개선을 검토한다.
* 단기적인 구현 편의보다 장기적인 아키텍처의 건전성을 우선한다.
* 임시 우회책, 불완전한 구현 또는 불필요한 폴백을 최종 해결책으로 간주하지 않는다.
* 변경 사항이 다른 컴파일러 단계, 런타임 및 백엔드에 미치는 영향을 확인한다.
* 기능 구현과 함께 필요한 테스트, 벤치마크 및 문서를 갱신한다.
* 기능이 동작한다는 이유만으로 작업을 완료 처리하지 않는다. 설계 적합성, 정확성, 안정성, 성능 및 회귀 검증까지 확인한다.

## 파이썬

* 파이썬은 .venv\Scripts\python.exe 또는 .venv\bin\python3 에 설치되어 있다.
