# 메모리 설계

| 문서 | 다루는 내용 |
| --- | --- |
| [객체 배치](object-layout.md) | 힙 객체 헤더와 본문 |
| [Perceus](perceus.md) | 참조 카운트 삽입과 제거 |
| [FBIP](fbip.md) | 죽는 객체의 메모리 재사용 |
| [Copy-on-Write](copy-on-write.md) | 공유 값 변경 전 복사 |
| [스택 승격](stack-promotion.md) | 탈출 분석과 스택 배치 |
| [Value Layout](value-layout.md) | 크기, 정렬, 필드 오프셋, 원소 간격 |
| [범용 Map 값 저장](generic-map-value-storage.md) | 공통 descriptor, typed 소유권과 Map 슬롯 |
| [공통 Map 구현](common-map-implementation.md) | 계층별 책임, 백엔드 공통화, 검증 행렬과 이관 순서(검토 대기) |
| [Pool과 Handle](pool-and-handle.md) | `Pool<T>`와 `Id<T>` |
| [지연 해제](deferred-drop.md) | 깊은 구조의 반복 해제 |
