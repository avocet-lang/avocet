---
title: 메모리 안전성 기준
id: QUALITY-MEM-001
type: quality
status: active
implementation: complete
since: v0.1.0
last-reviewed: 2026-12-16
related: [ARCH-MEM-001, DESIGN-MEM-002, DESIGN-MEM-003, QUALITY-TEST-001]
---

# 메모리 안전성 기준

| 위험 | 기준 | 검사 |
| --- | --- | --- |
| 누수 | 프로그램이 끝날 때 런타임 객체가 남지 않는다. | `AVOCET_STRICT_ALLOC_AUDIT=1`을 실행 픽스처 전체에 적용, LSAN |
| 메모리 증가 | 반복 프로그램의 최대 메모리가 10 MiB를 넘지 않는다. | CI의 R2 메모리 프로그램 |
| 해제 후 사용, 이중 해제 | 보고 0건 | ASAN으로 빌드한 런타임과 컴파일한 프로그램 |
| 데이터 레이스 | 보고 0건 | TSAN으로 원자적 승격, 태스크, 컴파일한 스레드 프로그램 |
| 스택 초과 | 깊은 구조의 해제와 승격이 재귀하지 않는다. | `remediation_r2_deferred` 프로그램과 승격 스트레스 테스트 |
| 고정된 버퍼의 이동 | 외부 코드가 사용하는 동안 주소가 유지된다. | C 콜백과 `PinGuard` 테스트 |

## 검토할 때 확인할 것

소유권 분석이나 런타임을 바꾸는 변경은 관련 [설계 문서](../design/README.md)의 불변 조건을 기준으로 검토한다. 특히 다음을 확인한다.

- 값을 읽는 새 경로를 [사용](../design/mir/optimization-pipeline.md#invariants)으로 세는가? 메서드의 수신 객체를 포함하는가?
- 새 컨테이너나 enum 형태가 원소까지 해제하는가?
- 필드를 원래 크기로 쓰는가?
- 조기 반환, `?`, 트랩, 취소 경로에서도 해제하는가?

## 알려진 예외

- CPython 자체의 할당은 LSAN에서 제외한다([`lsan-suppressions.txt`](../../.github/lsan-suppressions.txt)).
- [ADR-0008](../adr/0008-native-check-rejected-bodies.md)에 따른 네이티브 사전 검사는 엄격 감사 설정과 관계없이 수행한다.
