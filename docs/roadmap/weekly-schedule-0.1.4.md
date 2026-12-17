# 0.1.4 주간 작업 계획 — LANG-7 제안

## Objective

Map이 공통 값 레이아웃과 소유권 계약을 이용해 복합 값 및 다중 워드 값을 저장하도록 한다. 특정 Optional 타입의 예외 처리가 아니라 [RFC-0008](../rfcs/0008-generic-map-value-storage.md)의 일반 계약을 구현하고 검증한다.

## Related Documents

- [개선 계획의 3단계](improvement-plan-after-v0.1.1.md#3단계-기본-기능-014) · [RFC-0008](../rfcs/0008-generic-map-value-storage.md)
- [공통 Value Layout](../design/memory/value-layout.md) · [값 표현](../design/codegen/value-representation.md) · [ABI 하강](../design/codegen/abi-lowering.md) · [Perceus](../design/memory/perceus.md)
- [메모리 안전성](../quality/memory-safety.md) · [백엔드 일치](../quality/backend-parity.md) · [릴리스 기준](../quality/release-criteria.md)

## Tasks

아래 주차는 LANG-7의 작업 순서를 제안한 것으로 0.1.4의 LANG-1~LANG-6 전체 작업을 확정하는 일정은 아니다. 기존 LANG-1·LANG-2 우선순위를 지키며 관련 작업의 결과와 통합한다. 실제 착수 주차는 0.1.4 마일스톤에서 확정한다.

### 0.1.4-w1 — LANG-7 설계 확정과 기준선

- [ ] [RFC-0008](../rfcs/0008-generic-map-value-storage.md)을 검토·승인하고 ADR, 명세 및 현행 설계에 확정된 계약을 반영한다. PERF-5 및 LANG-1과의 의존 관계를 확인한다.
- [ ] 재현 사례와 기존 맵/JSON/LLVM 게이트의 결과, 맵 벤치마크 시간·할당 수·메모리 기준선을 기록한다. 타입 조합과 소유권 테스트 행렬, 성능 허용 기준을 확정한다.

### 0.1.4-w2 — LANG-7 공통 값 계약과 런타임

- [ ] 공통 타입 레이아웃·값 표현·typed clone/drop 계약을 구체화하고 기존 Map ABI 호출자를 조사·이관한다. 스칼라, 참조 값, 다중 워드 및 중첩 값의 저장, 이동, 조회, 교체, 복사와 해제를 런타임 단위 테스트로 검증한다.
- [ ] 기존 JSON과 스칼라 맵 기능을 유지하고, 맵 값마다 추가 힙 박싱이 발생하지 않는지 확인한다. 런타임 ABI 및 캐시 호환성 검사를 추가한다.

### 0.1.4-w3 — LANG-7 CFG와 Cranelift

- [ ] HIR/MIR 지원 판정과 CFG 소유권 처리, Cranelift JIT/AOT의 Map 초기화·조회·mutation·COW·정리를 새 계약에 연결한다.
- [ ] [`option_more_cases.avo`](../../tests/option_test/option_more_cases.avo)를 실행하고 실제 값 조회와 변경을 검증하는 공식 회귀를 추가한다. RFC의 전체 복합 타입 행렬, 조기 반환, 중첩 COW, 깊은 해제, LANG-1 연산 연동을 JIT·Debug 및 엄격 할당 감사로 검증한다.

### 0.1.4-w4 — LANG-7 LLVM 및 혼합 실행

- [ ] MLIR/LLVM의 맵 연산을 같은 런타임 계약에 연결하고 PERF-5의 맵 읽기 경로를 검증한다. 실제 LLVM Release 및 Cranelift/LLVM 혼합 모듈에서 값 생성·조회·전달·해제 결과를 비교한다.
- [ ] 타깃별 지원 판정 및 WASM 미지원 진단을 검증한다. WASM 맵 지원 확대 자체는 WASM-1에서 진행하도록 계약과 남은 검증을 연결한다.

### 0.1.4-w5 — LANG-7 통합 검증

- [ ] RFC의 검증 행렬을 Windows/Linux 네이티브에서 완료하고, `AVOCET_STRICT_ALLOC_AUDIT=1`, ASAN, 기존 CLI 회귀, JSON 및 성능 기준선 비교 결과를 기록한다. 실제 LLVM 미검증은 완료로 간주하지 않는다.
- [ ] 영문·한국어 명세, 백엔드 지원표, 설계, 변경 기록을 검증 결과와 동기화하고 공통 릴리스 게이트에 근거를 연결한다. 성능 또는 안전성 기준이 남으면 완료를 선언하지 않고 후속 주차에서 검증한다.

## Acceptance Criteria

- [RFC-0008의 Verification](../rfcs/0008-generic-map-value-storage.md#verification) 중 LANG-7 범위의 모든 필수 검증에 재현 명령과 통과 근거가 있다. 특정 Optional 타입만 허용하는 예외, 트리 방출기 우회, 묵시적인 LLVM fallback을 완료 근거로 사용하지 않는다.
- WASM-1과 PERF-2로 분리한 범위는 명시적으로 남기고, 미지원 타깃의 진단이 정확하다. `python tools/check-docs.py` 및 공통 릴리스 기준을 통과한다.

## Status

제안. RFC는 Draft이고 구현은 시작하지 않았다. LANG-7의 0.1.4 배정을 보존하며, 주차는 해당 버전 마일스톤에서 LANG-1~LANG-6 일정과 함께 조정한다. 0.1.2 사전 검토는 별도 링크로 관리한다.
