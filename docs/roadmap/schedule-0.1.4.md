# 0.1.4 주간 작업 계획 — LANG-1, LANG-3~7

## Objective

LANG-1, LANG-3~6의 기능과 LANG-7 범용 Map 저장을 구현·검증한다. `break`·`continue`인 LANG-2는 보류하며 함수형 반복 연산은 [RFC-0017](../rfcs/0017-functional-iteration-and-early-termination.md) 검토 후 별도로 범위와 버전을 정한다. LANG-7은 특정 Optional 타입의 예외 처리가 아니라 [RFC-0008](../rfcs/0008-generic-map-value-storage.md)의 일반 계약을 구현하고 검증한다.

## Related Documents

- [0.1 마일스톤](milestone-0.1.md) · [RFC-0008](../rfcs/0008-generic-map-value-storage.md) · [ADR-0018](../adr/0018-generic-map-value-storage.md) · [Map 값 저장 설계](../design/memory/generic-map-value-storage.md) · [RFC-0017](../rfcs/0017-functional-iteration-and-early-termination.md) · [ADR-0017](../adr/0017-defer-lang-2-until-iteration-rfc-review.md)
- [공통 Value Layout](../design/memory/value-layout.md) · [값 표현](../design/codegen/value-representation.md) · [ABI 하강](../design/codegen/abi-lowering.md) · [Perceus](../design/memory/perceus.md)
- [메모리 안전성](../quality/memory-safety.md) · [백엔드 일치](../quality/backend-parity.md) · [릴리스 기준](../quality/release-criteria.md)

## Tasks

주차별 계획은 LANG-1, LANG-3~7을 위한 제안 일정이다. LANG-2는 RFC-0017 검토가 끝날 때까지 구현하지 않는다. LANG-7은 승인된 RFC-0008과 현행 Map 값 저장 설계를 기준으로 구현한다. 정확한 native C ABI와 런타임 등록 세부사항은 구현 전에 확정한다. 모든 기능은 착수 시점에 공개 범위와 완료 근거를 확인하고, 아래에서 미정으로 표시한 의미론은 구현 전에 확정한다.

### 0.1.4-w1 — 공통 기준선과 승인된 RFC-0008

- [x] [RFC-0008](../rfcs/0008-generic-map-value-storage.md)을 승인하고 [ADR-0018](../adr/0018-generic-map-value-storage.md)과 [현행 설계](../design/memory/generic-map-value-storage.md)에 결정과 계약을 반영했다. 공개 지원 범위 명세는 구현 검증 후 갱신한다.
- [ ] LANG-1·LANG-3~6의 현재 지원 범위, 관련 회귀 결과와 대상 백엔드, 성능 기준선을 조사한다. LANG-1의 순회·순서·수정 동작과 LANG-3의 빈 리스트·범위 초과 결과, LANG-4의 타입·우선순위·시프트 범위, LANG-5의 범위 경계, LANG-6의 비교 타입과 Attribute 후보를 구현 전에 명세한다.

### 0.1.4-w2 — LANG-7 공통 값 계약과 런타임

- [ ] 승인된 공통 descriptor와 typed clone/move/drop 계약을 구현하고, 정확한 native C ABI와 런타임 등록 방식을 확정한 뒤 기존 Map ABI 호출자를 이관한다. 스칼라, 참조 값, 다중 워드 및 중첩 값의 저장, 이동, 조회, 교체, 복사와 해제를 런타임 단위 테스트로 검증한다.
- [ ] 기존 JSON과 스칼라 맵 기능을 유지하고, 맵 값마다 추가 힙 박싱이 발생하지 않는지 확인한다. 런타임 ABI 및 캐시 호환성 검사를 추가한다.

### 0.1.4-w3 — LANG-1 Map API와 LANG-7 Cranelift 연결

- [ ] Map의 포함 확인, 안전 조회, 삭제와 키 목록 API를 구현한다. 없는 키와 빈 맵의 결과를 명세대로 처리하고 지원 키·값 타입의 JIT·Debug 회귀를 추가한다.
- [ ] HIR/MIR 지원 판정과 CFG 소유권 처리, Cranelift JIT/AOT의 Map 초기화·조회·변경·COW·정리를 공통 값 계약에 연결한다. [`option_more_cases.avo`](../../tests/option_test/option_more_cases.avo)의 실제 값 조회·변경을 포함해 다중 워드 및 중첩 값과 엄격 할당 감사를 검증한다.

### 0.1.4-w4 — LANG-1 순회와 LANG-3 리스트 변경

- [ ] Map 순회 API를 정하고 순서와 순회 중 변경 동작을 명세·구현한다. JIT·Debug·LLVM Release에서 같은 결과를 검증하고, WASM 지원 여부는 WASM-1 범위와 구분해 진단한다.
- [ ] 리스트 `pop`, `insert`, `remove`, `clear`를 구현한다. 빈 리스트와 범위 초과 결과, 반환값과 변경 의미를 명세하고 정상·경계·실패 회귀를 추가한다.

### 0.1.4-w5 — LANG-4 수학 연산과 메서드

- [ ] 수학 연산자와 메서드의 지원 타입, 우선순위, 결합 방향, 정수 오버플로, 나눗셈·나머지와 시프트 경계를 정해 구현한다. 승인된 의미론을 영문·한국어 명세에 반영한다.
- [ ] 정수 폭과 부동소수점 타입, 경계값, 잘못된 시프트 범위를 포함한 회귀를 JIT·Debug·실제 LLVM Release에서 실행하고 결과를 비교한다.

### 0.1.4-w6 — LANG-5 범위 반복과 `enumerate`

- [ ] 정수 범위 반복의 경계 포함 여부, 증가·감소, 빈 범위, 부호·폭과 오버플로 종료 동작을 확정하고 `for` 하강을 구현한다.
- [ ] `enumerate`의 인덱스 시작값과 인덱스 타입, 중첩 순회 동작을 확정한다. 빈·한 원소·경계 범위와 중첩 순회를 JIT·Debug·LLVM Release에서 검증한다.

### 0.1.4-w7 — LANG-6 구조적 동등 비교

- [ ] 구조적 비교를 지원할 타입과 비교 의미를 정한다. 레코드, 튜플, enum, 리스트, Option·Result와 맵의 지원 여부 및 부동소수점 NaN 동작을 명시한다.
- [ ] 지원 타입의 `==`·`!=`를 구현하고 중첩 값, 다른 variant, 빈 컬렉션, NaN과 백엔드 일치 회귀를 추가한다. 미지원 타입은 모호한 런타임 결과 대신 정확한 진단을 낸다.

### 0.1.4-w8 — LANG-6 컴파일 타임 Attribute

- [ ] 컴파일 타임 Attribute의 이름, 적용 대상, 인자 타입, 조건식, 평가 시점과 진단을 확정한다. 합의된 범위만 구현 대상으로 삼고, 범위를 확정하지 못한 Attribute는 추가하지 않는다.
- [ ] 선택한 Attribute의 정상·경계·오류 사례를 검사하고 명세와 지원 타깃을 동기화한다. 컴파일 타임 평가가 런타임 부작용이나 백엔드별 의미 차이를 만들지 않는지 확인한다.

### 0.1.4-w9 — LANG-7 LLVM 및 혼합 실행

- [ ] MLIR/LLVM의 Map 연산을 같은 런타임 계약에 연결하고 PERF-5의 읽기 경로를 검증한다. 실제 LLVM Release 및 Cranelift/LLVM 혼합 모듈에서 값 생성·조회·전달·해제 결과를 비교한다.
- [ ] 타깃별 지원 판정과 WASM 미지원 진단을 검증한다. WASM 맵 지원 확대 자체는 WASM-1 범위로 남긴다.

### 0.1.4-w10 — LANG-1·3~7 통합 검증 및 릴리스 게이트

- [ ] RFC-0008 검증 행렬을 Windows·Linux 네이티브에서 실행하고 `AVOCET_STRICT_ALLOC_AUDIT=1`, ASAN, 기존 CLI 회귀, JSON과 성능 기준선 결과를 기록한다. LLVM 실행을 검증하지 못하면 완료로 판정하지 않는다.
- [ ] LANG-1·3~6의 경계·상호작용 회귀와 LANG-7의 다중 워드·중첩 값·혼합 실행을 통합 검증한다. 영문·한국어 명세, 설계와 지원표를 결과에 맞추고 공통 릴리스 게이트에 근거를 연결한다.

## Acceptance Criteria

- LANG-1·3~6은 확정된 API·의미론·지원 범위와 테스트 근거를 갖는다. 미결정 Attribute나 타깃을 완료로 표시하지 않는다.
- [RFC-0008의 Verification](../rfcs/0008-generic-map-value-storage.md#verification) 중 LANG-7 범위의 필수 검증에 재현 명령과 통과 근거가 있다. 특정 Optional 타입 예외, 트리 방출기 우회, 묵시적 LLVM fallback은 완료 근거로 인정하지 않는다.
- LANG-2는 RFC-0017 검토 전까지 보류 상태로 남는다. WASM-1과 PERF-2 범위도 별도로 표시한다. `python tools/check-docs.py`와 공통 릴리스 기준을 통과한다.

## Status

제안 일정이며 구현은 시작하지 않았다. RFC-0008은 승인되었고 ADR-0018 및 현행 설계에 반영되었다. LANG-2는 보류한다. 함수형 반복 연산의 범위는 RFC-0017 검토 후 결정한다. 0.1.2 사전 검토는 LANG-7 구현과 별도 범위로 유지한다.
