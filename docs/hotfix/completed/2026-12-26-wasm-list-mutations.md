# Hotfix: WASM 리스트 변경 메서드

상태: `complete` | 담당: `미정` | 작성일: `2026-12-26`

## 문제

### 현재 동작과 근거

다음은 기존 백로그에서 옮긴 기록이다. 과거 결과와 제안이며 이번에 재현하거나 승인한 결과는 아니다. 묶인 원본 항목은 관련 이슈의 맥락을 보존하기 위해 그대로 둔다.

- WASM의 리스트 `pop`, `insert`, `remove`, `clear`. 지금은 빌드와 `check --target wasm32-wasip2`에서 거부한다.

### 기대 동작

이 계획의 대상은 **WASM 리스트 변경 메서드**이다. pop·insert·remove·clear 각각의 정상·경계·COW·소유권 및 타깃 진단을 검증한다.

### 재현

위 기록의 재현 방법·테스트·보고서를 출발점으로 사용한다. 구체적인 입력, 환경 또는 명령이 없는 항목은 첫 조사 단계에서 작성하고 실제 결과를 기록한다.

## 영향과 원인

대상과 과거 관찰은 위 기록을 따른다. 아래는 이번에 확인한 결과다.

2026-12-26 Windows 조사: `target/debug/avocet.exe check --target wasm32-wasip2 tests/llvm_values/list_mutation.avo`와 같은 입력의 `build`는 모두 네 메서드 호출에 `E4017`을 내고 종료 코드 1로 실패했다. 이는 현재 영문·한국어 명세의 WASM 미지원 기록과 일치한다. MIR 타깃 검사가 호출을 명시적으로 거부하며, 공통 하강의 `insert`·`pop`·`remove`·`clear` 경로는 WASM을 제외하고 WASM 인코더에도 해당 연산이 없다. 진단만 제거해서는 실행 기능이 생기지 않는다.

[리스트 변경 소유권](../../design/memory/copy-on-write.md#list-mutation-ownership)과 [값 배치](../../design/memory/value-layout.md)는 COW 분리, 원소 이동과 typed drop, 0·1·2·4·8·16바이트 값을 요구한다. WASM 구현은 기존 계약을 유지하며 양쪽 언어 명세와 [WASM 설계](../../design/codegen/wasm.md)를 갱신했다. 좁은 부호 있는 원소를 제거할 때 네이티브가 부호를 확장하지 않던 차이도 발견해 Cranelift와 LLVM에서 수정했다.

## 범위

### 포함

- WASM 리스트 변경 메서드의 원인·필요성 및 기존 계약 조사와 위 완료 목표에 필요한 변경·검증.
- 관련 명세·설계, 회귀 테스트, 타깃 및 결과 기록의 갱신.

### 제외

- 위에 인용된 묶음 항목 중 이 계획의 대상이 아닌 다른 이슈의 구현.
- 이 계획에서 새로운 언어 의미론이나 내부 설계를 확정하는 것.

## 관련 계약과 설계

- 위 원본 기록의 링크와 [문서 관리 정책](../../documentation-policy.md), [백엔드 일치 기준](../../quality/backend-parity.md), [테스트 전략](../../quality/testing-strategy.md)을 출발점으로 한다.
- 변경 전 관련 영문·한국어 명세와 해당 설계·RFC·ADR을 확인한다. 계약 또는 설계가 불명확하면 결정을 먼저 기록한다. 성능 작업은 [성능 목표](../../quality/performance-targets.md)를 따른다.

## 수정 계획

1. [x] 현재 소스·환경에서 사례와 기존 테스트를 확인하고 재현 명령, 영향 범위와 미확인 원인을 기록한다.
2. [x] 관련 계약·설계와 대안을 검토하고 필요한 결정을 구현 전에 확정한다. 보류 중인 필요성·외부 환경 조건은 그대로 확인한다.
3. [x] 이 이슈에 필요한 변경과 독립적인 회귀 또는 측정 방법을 구현한다.
4. [x] 영향받는 타깃과 오류·경계·소유권을 검증하고 관련 문서와 실제 결과를 갱신한다. 전체 문서 검사의 별도 imported-const 문서 오류는 아래에 기록한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 원본 사례 | `AVOCET_REQUIRE_WASMTIME=1 cargo test -p avocet-cli --test wasm_cli_e2e list_mutation_ -- --nocapture` | pop·insert·remove·clear 각각의 정상·경계·COW·소유권 및 타깃 진단을 검증한다. | Windows 4개 통과. 음수·범위 초과 삽입 E3023, 네이티브 출력 및 WASM live 0바이트 확인 |
| 회귀와 타깃 | `AVOCET_TEST_REQUIRE_LLVM=1 cargo test -p avocet-cli --test week97_llvm_pools_maps_e2e list_mutation -- --nocapture`; `cargo test -p avocet-cli --test check_target_e2e`; `cargo test -p avocet-codegen-mlir --test wasm_wit_tests` | 정상·오류·경계와 적용 대상 일치; 미검증 플랫폼을 명시 | Windows에서 기존 리스트 회귀와 좁은 부호 값의 JIT·Debug·실제 LLVM Release, 타깃 검사 14개, WASM WIT 11개 통과. Linux·macOS 미실행 |
| 문서 검사 | `.venv\Scripts\python.exe tools/check-docs.py` | 문제 0건 | 이전 검사 377개 문서 문제 0건. 이후 병행 중인 imported-const 문서 이동에서 링크·목록 오류 2건 발생 |

## 위험과 복구

- 계약·호환성·소유권 또는 기존 성능의 회귀 가능성을 조사한다. 성능 변경은 정확성과 기존 동작을 보존한다.
- 문제가 있으면 해당 변경을 되돌리고 기존 검증된 동작이나 진단을 유지한다. 확인되지 않은 우회책을 완료로 표시하지 않는다.

## 결과

Windows에서 기존 픽스처의 `E4017`을 재현한 뒤 WASM 리스트 변경 하강과 버퍼 이동·해제를 구현했다. 회귀는 단독 및 공유 리스트, 중첩 레코드와 맵, 0·1·2·4·8·16바이트 원소, 중첩 옵션, 제거 결과의 소유권을 검사한다. 좁은 부호 값의 네이티브 처리도 바로잡았다. 전체 워크스페이스 테스트와 다른 OS는 실행하지 않았다.
