# <major>.<minor>.<patch> 주간 일정

## Objective

<이 patch에서 달성할 결과를 요약한다. 범위와 완료 조건은 `milestone-<major>.<minor>.md`를 링크한다.>

## Related Documents

- 해당 minor 마일스톤: `milestone-<major>.<minor>.md`
- 관련 문서: `../spec/<specification>.md`, `../design/<area>/<design>.md`
- [릴리스 기준](../quality/release-criteria.md)과 [릴리스 절차](../guides/contributing/release-process.md)

## Tasks

### <major>.<minor>.<patch>-w1 — <주간 목표>

- [ ] <관찰 가능한 작업과 기대 결과를 적는다. 완료 후 테스트·측정 결과 또는 보고서를 링크한다.>
  - 검증: `<재현 가능한 명령>`

### <major>.<minor>.<patch>-w2 — <주간 목표>

- [ ] <작업과 완료 근거를 적는다. 주차가 더 필요하면 같은 형식으로 추가한다.>
  - 검증: `<재현 가능한 명령>`

## Acceptance Criteria

- [ ] 해당 minor 마일스톤의 patch 완료 조건을 각각 검증 근거와 연결한다.
- [ ] 변경한 명세·설계·진단 및 백엔드의 일관성을 확인한다.
- [ ] `python tools/check-docs.py`와 [공통 릴리스 기준](../quality/release-criteria.md)을 확인한다.
- [ ] 미완료 조건은 이유와 후속 작업을 명시하고 완료로 표시하지 않는다.

## Status

<제안 / 진행 중 / 완료 / 보류 중 하나와 현재 상태를 적는다. 완료 또는 보류 판정에는 근거를 링크한다.>
