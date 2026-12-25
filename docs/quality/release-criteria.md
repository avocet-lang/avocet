---
title: 릴리스 기준
id: QUALITY-REL-001
type: quality
status: active
implementation: complete
since: v0.1.1
last-reviewed: 2026-12-25
related: [QUALITY-TEST-001, QUALITY-CONF-001, QUALITY-MEM-001, QUALITY-PARITY-001, QUALITY-PERF-001]
---

# 릴리스 기준

모든 버전에 적용한다. 버전별 추가 조건은 [`roadmap/releases/`](../roadmap/README.md)에 적는다. 기준을 낮춰 통과시키지 않는다. 통과하지 못하면 배포를 미루거나 범위를 줄인다.

## 필수 조건

1. 태그할 커밋에서 CI의 모든 작업이 통과한다. 여기에는 그 소스의 [로컬 테스트 보고서](testing-strategy.md#결과-보고서) 확인이 포함된다.
2. [명세 준수](language-conformance.md), [메모리 안전성](memory-safety.md), [백엔드 일치](backend-parity.md) 기준의 위반이 없다.
3. 이전 버전의 `tests/ui/pass`, 공개 예제, 데모의 결과가 유지된다. 의도한 변경은 `CHANGELOG.md`에 있다.
4. 필수 검사에서 건너뛴 테스트가 없다. 확인하지 못한 항목은 보고서에 적는다.
5. 성능을 이전 버전과 비교하고, 느려진 항목은 원인이나 후속 작업을 기록한다.
6. 명세 버전, 제품 버전, VS Code 확장 버전, `CHANGELOG.md`가 맞는다.
7. 배포 아카이브를 저장소 밖에서 풀어 실행한다. `tools/package-release.py --smoke`가 검사한다.
8. 문서 검사가 통과하고, 바뀐 설계 문서가 구현과 일치한다.

## 기록

결과는 `docs/reports/release-validation/<버전>-release-gate.md`에 남긴다. 기준마다 판정과 근거를 적고 [보고서 템플릿](../templates/report.md)을 사용한다. 실행 절차는 [릴리스 절차](../guides/contributing/release-process.md)에 있다.
