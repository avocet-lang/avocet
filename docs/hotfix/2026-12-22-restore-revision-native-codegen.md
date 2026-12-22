# Hotfix: 네이티브 구조체 필드 갱신과 리스트 인덱싱 지원

상태: draft | 담당: 미정 | 작성일: 2026-12-22

## 문제

### 현재 동작

[restore_revision.avo](../../examples/not_yet_implemented/restore_revision.avo)는 구조체 필드에 리스트 인덱싱으로 얻은 구조체 값을 대입한다. 네이티브 x86_64 Linux에서 avocet check는 이 프로그램을 거부한다.

~~~text
error[E4017]: Native code for 'x86_64-unknown-linux-gnu' does not support this statement in this body yet.
  --> examples/not_yet_implemented/restore_revision.avo:11:8
error[E4017]: Native code for 'x86_64-unknown-linux-gnu' does not support the call 'restore_revision' in this body yet.
  --> examples/not_yet_implemented/restore_revision.avo:22:5
~~~

첫 진단은 함수 안의 미지원 문장을 가리킨다. 호출 진단은 함수 본문이 선택된 네이티브 경로에서 컴파일되지 않는 데 따른 후속 진단이다.

### 기대 동작

restore_revision이 document.history[document.current_index]를 읽어 document.current에 대입하고, 함수 호출과 테스트가 네이티브 경로에서 컴파일·실행되어야 한다. 선택한 이력 항목이 유효한 경우 현재 리비전의 text가 saved가 되는지 확인한다.

### 재현

저장소 루트에서 실행한다.

~~~sh
avocet check examples/not_yet_implemented/restore_revision.avo
~~~

현재는 E4017 두 건과 종료 코드 1을 반환한다. 수정 후 check는 정상 종료하고 두 E4017이 모두 사라져야 한다.

## 영향과 원인

- 영향받는 사용자·기능·타깃: 호스트 네이티브 코드 생성에서 구조체 필드에 인덱싱 결과를 대입하는 함수와 그 호출부. Release의 LLVM 하강 및 Cranelift 선택 경로도 확인한다.
- 원인 판단: 명세상 금지된 구문이라는 근거는 없다. 정적 타입 검사는 통과하고 네이티브 선택 분석이 함수 본문을 거부한다. 구현 결함 또는 미완성 지원으로 판단한다.
- 근거: [예제](../../examples/not_yet_implemented/restore_revision.avo), [jit_ownership.rs](../../crates/avocet-codegen-cranelift/src/jit_ownership.rs)의 MIR 명령 지원 판정과 E4017 기록, [codegen_support.rs](../../crates/avocet-mir/src/codegen_support.rs)의 공통 MIR 지원 검사.
- 명세상 제한인지 구현 결함인지: 명세의 제어 흐름·데이터 정의 절은 구조체와 필드 대입을 제시하고 리스트 절은 인덱스 읽기·쓰기를 정의한다. 현재 백엔드 제한 절은 이 조합을 명시적으로 제외하지 않는다. 명세 제한보다 네이티브 구현 누락에 해당한다.

진단에는 세부 거부 이유가 없으므로 정확히 어떤 MIR 명령 또는 소유권 조건이 최초 원인인지는 조사 단계에서 확정한다.

## 범위

### 포함

- RHS가 구조체 리스트 인덱스 읽기인 구조체 필드 대입 지원.
- 리스트 원소 소유권 이동·복제 및 기존 필드 값 해제가 Perceus/COW 규칙을 지키는지 확인.
- 불변식 검사와 동적 인덱스 범위 검사가 보존되는지 확인.
- check, test, Debug와 Release의 실제 선택 경로에서 동작 확인.

### 제외

- 모든 중첩 필드·인덱스 대입 조합을 포괄하는 일반화.
- WASM 지원 확대. 미지원이면 해당 타깃의 현행 진단을 유지하고 결과를 기록한다.
- 언어 의미론 또는 공개 타입 규칙 변경.

## 관련 계약과 설계

- 명세: [한국어 압축 명세](../spec/avocet-spec.ko.md)의 제어 흐름 및 데이터 정의, 리스트 인덱싱·대입, 현재 백엔드 제한 사항.
- 설계: [Cranelift 코드 생성](../design/codegen/cranelift.md), [Perceus](../design/memory/perceus.md), [백엔드 일치 기준](../quality/backend-parity.md).
- 기존 회귀: [구조체 필드 대입](../../tests/ui/pass/alpha3_structs_06_mut_field_chain.avo), [중첩 구조체](../../tests/ui/pass/alpha3_structs_04_nested_struct.avo), [구조체 별칭 MIR 진단](../../tests/ui/fail_mir/err_complex_struct_aliasing.avo).

조사 결과가 현행 설계와 충돌하면 코드 우회 대신 설계 문서를 먼저 갱신한다. 공개 의미론 변경이 필요하면 이 작업을 중단하고 명세 변경 절차로 재분류한다.

## 수정 계획

1. [ ] 예제의 소유권 CFG/MIR을 확인하고 jit_ownership의 최초 rejection 원인과 명령을 특정한다.
2. [ ] 확인한 원인에 한정해 RHS 인덱스 읽기와 필드 대입 경로를 지원한다. 인덱스 평가 1회, 범위 검사, 기존 필드 값 해제, 리스트 원소 소유권 보존 및 필요한 COW를 기존 MIR 계약에 맞춘다.
3. [ ] 이 예제를 회귀 사례로 등록하고 정상 결과와 인덱스 경계 조건을 검증한다. 중첩 레코드 및 리스트 필드 갱신 회귀도 실행한다.
4. [ ] Cranelift JIT·Debug/AOT와 가능한 LLVM Release 경로에서 결과를 확인한다. 남는 타깃 제한은 정확한 E4017 위치와 이유로 진단되는지 확인한다.
5. [ ] 실제 구현과 다른 설계·명세만 갱신하고 문서 검사를 실행한다. 예제가 정상 실행되면 not_yet_implemented 목록에서 제거하거나 지원 완료로 표시한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 재현 사례 검사 | avocet check examples/not_yet_implemented/restore_revision.avo | 정상 종료, E4017 없음 | 미실행 |
| 실행 결과 | avocet test examples/not_yet_implemented/restore_revision.avo | 테스트가 선택한 이력 항목으로 현재 리비전을 복원하고 통과 | 미실행 |
| 네이티브 회귀 | 관련 Cranelift JIT·Debug/AOT·Release e2e | 지원 경로에서 같은 결과, 기존 COW·필드 대입 회귀 통과 | 미실행 |
| 범위·메모리 안전성 | 관련 MIR 및 런타임 회귀 | 인덱스 검사와 필드 교체의 소유권·해제 규칙 보존 | 미실행 |
| 문서 검사(문서 변경 시) | .venv/bin/python3 tools/check-docs.py | 문제 0건 | 미실행 |

## 위험과 복구

- 회귀 가능성이 있는 영역: 구조체 필드 대입, 구조체 리스트 인덱싱, COW 복제, Perceus 해제와 불변식 검사.
- 실패 시 복구: 최초 거부 명령의 지원 분기로 변경을 제한한다. 관련 회귀가 실패하면 해당 분기를 되돌린다. E4017 사전 검사를 제거해 우회하지 않는다.
- 호환성: 문법과 공개 시그니처는 바꾸지 않는다. 백엔드 동작 차이가 해소되기 전에는 지원 완료로 표시하지 않는다.

## 결과

구현 후 실제 변경 파일, 검증 명령과 결과, 남은 제한을 기록한다. 계획과 다른 항목은 이유와 함께 설명한다.
