# 개발 계획

계획은 장기 목표에서 patch별 작업과 주별 실행으로 내려간다.

> [!NOTE]
> **GitHub Projects 및 Issues 이전 안내 (2027-01-02):**
> 2027-01-02부터 로드맵·마일스톤·주별 일정의 실행과 상태 추적은 [Avocet Development (GitHub Projects #2)](https://github.com/orgs/avocet-lang/projects/2), [GitHub Issues (`label:roadmap`)](https://github.com/avocet-lang/avocet/issues?q=label%3Aroadmap), [Milestones](https://github.com/avocet-lang/avocet/milestones)를 기준으로 관리한다.
>
> - 기존 주별 일정(`schedule-0.1.0`~`0.1.9`), [0.2 마일스톤](milestone-0.2.md)(`0.2.0`), [1.x 로드맵](roadmap-1.md)(`v0.3`~`v1.0`) 전체 192건과 12개 Milestone(`v0.1.0`~`v0.1.9`, `v0.2.0`, `v1.0.0`)을 GitHub Issues와 Project #2에 등록했다.
> - 이 디렉터리의 기존 주별 일정 문서는 과거 개발 이력 보존용 아카이브로 유지하며, 신규 일정 등록과 진행 상태 갱신은 GitHub Projects #2와 Issues(`roadmap` 라벨)·Milestones에서 관리한다.
> - 릴리스 범위와 검증 보고서 링크는 기존대로 `releases/`와 [`docs/reports/`](../reports/README.md)에 기록한다.

| 계층 | 문서 | 내용 |
| --- | --- | --- |
| 로드맵 | [roadmap-1.md](roadmap-1.md) | `v1.0.0`까지 minor별 목표 |
| 마일스톤 | [milestone-0.1.md](milestone-0.1.md), [milestone-0.2.md](milestone-0.2.md) | 해당 minor의 patch별 작업과 완료 조건 |
| 주별 일정 | [schedule-0.1.0.md](schedule-0.1.0.md), [schedule-0.1.1.md](schedule-0.1.1.md), [schedule-0.1.2.md](schedule-0.1.2.md), [schedule-0.1.3.md](schedule-0.1.3.md), [schedule-0.1.4.md](schedule-0.1.4.md), [schedule-0.1.5.md](schedule-0.1.5.md), [schedule-0.1.6.md](schedule-0.1.6.md), [schedule-0.1.7.md](schedule-0.1.7.md), [schedule-0.1.8.md](schedule-0.1.8.md), [schedule-0.1.9.md](schedule-0.1.9.md) | patch의 주별 계획·실행 기록 |
| 일정 템플릿 | [schedule-template.md](schedule-template.md) | 새 patch 일정의 공통 형식 |
| 릴리스 | [v0.1.0](releases/v0.1.0.md), [v0.1.1](releases/v0.1.1.md), [v0.1.2](releases/v0.1.2.md), [v0.1.3](releases/v0.1.3.md), [v0.1.4](releases/v0.1.4.md), [v0.1.5](releases/v0.1.5.md), [v0.1.6](releases/v0.1.6.md), [v0.1.7](releases/v0.1.7.md) | patch별 릴리스 범위와 상태 |
| 미배정 작업 | [backlog.md](backlog.md) | 아직 버전이 정해지지 않은 작업 |
| 기술 부채 | [technical-debt.md](technical-debt.md) | 알려진 구조 문제와 임시 구현 |

주별 일정은 `schedule-<major>.<minor>.<patch>.md`로 이름 짓고 [일정 템플릿](schedule-template.md)을 사용한다. v0.1.0의 Week 1–84 기록은 [통합 일정](schedule-0.1.0.md)에, 이후 주차는 해당 제품 버전의 일정에 기록한다. 계획 문서에는 기술 설계를 정의하지 않고 관련 [설계 문서](../design/README.md)를 링크한다.

## 문서 체계 유지 규칙

이 계층은 버전이 늘어나도 유지한다. 새 계획을 추가하거나 기존 계획을 갱신할 때 다음 규칙을 적용한다.

- `roadmap-<major>.md`에는 해당 major의 `v<major>.0.0`까지 minor별 목표와 순서만 둔다.
- `milestone-<major>.<minor>.md`에는 해당 minor의 patch별 작업, 상태와 완료 조건을 둔다.
- `schedule-<major>.<minor>.<patch>.md`에는 해당 patch의 주별 계획과 실행 기록을 둔다.
- 새 일정 문서는 [일정 템플릿](schedule-template.md)을 복사해 작성하고, 해당 없는 절만 제거한다.
- 릴리스 결과와 검증 근거는 해당 릴리스 문서와 보고서에 기록하고, 상위 계획에서는 링크한다.
- 같은 계획 내용을 별도 개선 계획 문서에 복제하지 않는다. 범위가 정해지지 않은 버전은 추측해 채우지 말고 미정으로 표시한다.
- 파일을 추가·이동·이름 변경하면 이 목록과 상위 문서의 링크를 함께 갱신하고 `python tools/check-docs.py`로 확인한다.
