# 메모리 설계

| 문서 | 다루는 내용 |
| --- | --- |
| [객체 배치](object-layout.md) | 힙 객체 헤더와 본문 |
| [Perceus](perceus.md) | 참조 카운트 삽입과 제거 |
| [FBIP](fbip.md) | 죽는 객체의 메모리 재사용 |
| [Copy-on-Write](copy-on-write.md) | 공유 값 변경 전 복사 |
| [스택 승격](stack-promotion.md) | 탈출 분석과 스택 배치 |
| [Value Layout](value-layout.md) | 크기, 정렬, 필드 오프셋, 원소 간격 |
| [범용 Map 값 저장](generic-map-value-storage.md) | 공통 `MapValuePlan`·`ValueDescriptorV1` 기반 Map 저장, 소유권, 혼합 ABI 및 검증 계약 (단일 기준) |
| [공통 ReleasePlan](release-plan.md) | 네이티브 전 위치의 저장·해제 계획 단일화, 리스트 `drop_at` 폴백 및 동시성 승격 정책 경계 |
| [공통 Map 구현](common-map-implementation.md) | 0.1.5 이관 설계안 (`generic-map-value-storage.md`로 통합·대체됨) |
| [Pool과 Handle](pool-and-handle.md) | `Pool<T>`와 `Id<T>` |
| [지연 해제](deferred-drop.md) | 깊은 구조의 반복 해제 |
