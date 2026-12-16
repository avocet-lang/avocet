# 마일스톤: 0.1.1 배포와 문서 체계 전환

## Objective

0.1.1의 기능과 검증은 끝났다. 문서를 명세와 설계 중심으로 개편한 뒤 0.1.1을 배포한다.

## Related Documents

- [0.1.1 릴리스 범위](releases/v0.1.1.md)
- [문서 관리 정책](../documentation-policy.md)
- [릴리스 절차](../guides/contributing/release-process.md)

## Tasks

- [x] 0.1.1 기능 구현과 [릴리스 게이트](../reports/release-validation/v0.1.1-release-gate.md) 통과
- [x] 문서를 용도별 폴더로 재구성하고 마일스톤에서 설계를 분리
- [x] 문서 링크와 메타데이터 검사를 CI에 추가
- [x] `v0.1.1` 태그를 최종 커밋으로 옮기고 `CHANGELOG.md`의 날짜 확인
- [x] 릴리스 워크플로 실행과 배포 파일 확인
- [ ] [개선 계획](improvement-plan-after-v0.1.1.md)에서 다음 버전의 범위와 완료 조건 결정

## Acceptance Criteria

- `python tools/check-docs.py`가 통과한다.
- 태그가 가리키는 커밋에서 [공통 릴리스 기준](../quality/release-criteria.md)이 모두 통과한다.
- GitHub Release에 다섯 플랫폼의 아카이브와 체크섬, VS Code 확장이 있다.

## Status

0.1.1은 2026-12-16에 [배포했다](https://github.com/avocet-lang/avocet/releases/tag/v0.1.1). 다음 버전의 범위를 정하면 이 문서를 새 마일스톤으로 바꾼다.
