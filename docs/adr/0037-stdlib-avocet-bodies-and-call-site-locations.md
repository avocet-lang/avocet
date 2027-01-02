---
title: 표준 라이브러리의 Avocet 본문을 사용하고 호출 위치를 숨은 인자로 전달한다
id: ADR-0037
type: adr
status: active
implementation: verified
since: v0.1.9
last-reviewed: 2027-01-02
related: [RFC-0026, ADR-0036, DESIGN-STD-002]
---

# ADR-0037: 표준 라이브러리의 Avocet 본문을 사용하고 호출 위치를 숨은 인자로 전달한다

## Context

[ADR-0036](0036-stdlib-declarations-as-source.md)으로 [RFC-0026](../rfcs/0026-avocet-stdlib-and-builtin-bindings.md)의 1단계(`stdlib/std/*.avo`를 유일한 선언 원본으로 사용하고 내장 구현에 연결)를 완료했다. 이제 기존 내장 함수를 조합하는 새 표준 라이브러리 API를 컴파일러·런타임 수정 없이 Avocet 본문으로 작성하고, `std` 본문에서 발생한 계약 위반과 트랩을 사용자 코드의 호출 위치와 연결해 보고해야 한다.

## Decision

[RFC-0026](../rfcs/0026-avocet-stdlib-and-builtin-bindings.md)의 2단계(Avocet 본문 컴파일과 4백엔드 진단 위치 전달)와 3단계(기존 내장 함수의 선별적 본문 이전)를 승인하고 구현을 완료했다(2027-01-02). 승인하면서 다음을 확정한다.

| 항목 | 결정 |
| --- | --- |
| 첫 공개 본문 대상 | `stdlib/std/par.avo`의 비제네릭 도우미 7개(`scale_add`, `scale_add_f64`, `dot_f32`, `dot_f64`, `sum_f32`, `sum_f64`, `sum_i64`)를 Avocet 본문으로 복원한다. `map`, `zip_map`, `reduce`는 SIMD/GPU 커널을 유지하도록 `pub extern fn`으로 둔다 |
| 컴파일 범위 | 프로그램(단일 파일·작업 공간·MCP·LSP)이 실제로 참조하는 본문 보유 `std` 모듈과 그 추이 의존 모듈만 컴파일 그래프에 포함한다. 사용하지 않는 `std` 모듈은 컴파일하지 않는다 |
| 캐시 무효화 | 작업 공간 빌드 캐시 지문에 내장 표준 라이브러리 소스의 SHA-256 지문을 포함하고, Cranelift·LLVM 객체 캐시는 생성된 함수/모듈 IR 해시로 본문 변경을 자동 무효화한다 |
| 호출 위치 전달 | 호출 위치 전달이 필요한 `std` 본문 함수에만 마지막 숨은 `i32`/`u32` 위치 식별자 인자를 추가한다. 일반 사용자 공개 함수의 시그니처와 FFI ABI는 바꾸지 않으며, 정상 실행 경로에서 위치 테이블 조회나 별도 호출 스택을 두지 않는다. 비동기 함수는 작업 상태에 위치 식별자를 보존한다 |
| 단계적 검증 | 2a(내장 `std` 본문 컴파일·캐시·xtask·`std.par` 7개 함수)를 기준선으로 삼아 2b(4백엔드 숨은 `u32` 위치 인자·보조 위치·전후 성능·GPU 비교)와 3단계(`std.mime.from_extension` 본문 이전, `std.path`·`std.url`은 `extern fn` 유지)를 순차 검증했다 |

## Alternatives

- **`std` 본문을 모든 호출 위치에 인라인한다.** 모듈 경계 비용은 줄지만 호출 위치마다 본문과 커널이 복제되어 실행 파일 크기와 컴파일 시간이 커진다.
- **스레드 지역 호출 스택이나 전역 `LAST_CALL_SITE` 갱신만으로 `std` 호출 위치를 추적한다.** 구현은 단순하지만 모든 호출 전후에 TLS 쓰기·복원 비용이 들고, 비동기 일시 중단·재개와 WASM에서 일관된 위치 보존이 어렵다.
- **모든 함수에 숨은 위치 인자를 붙인다.** 호출 위치 전달이 필요 없는 사용자 함수와 FFI 경계까지 레지스터 압박과 ABI 복잡도를 키운다.

## Consequences

- `stdlib/std/*.avo`에 `pub fn` 본문을 추가하면 컴파일러·런타임 코드 수정 없이 새 공개 API를 제공할 수 있고, `cargo xtask std check`가 본문의 타입·계약·MIR·네이티브 선택까지 함께 검사한다.
- `std.par.scale_add`·`sum_i64` 등의 호출은 모듈 간 호출로 하강되며, 본문 내부의 `std.par.zip_map`·`std.par.reduce`는 기존 SIMD·GPU 커널 경로를 그대로 사용한다.
- `std` 본문 내부의 `requires` 위반 등 호출자 책임 오류는 사용자 호출 위치를 주 위치로, `std` 선언/본문 위치를 보조 정보로 보고한다.
- 숨은 위치 인자의 정상 경로 비용은 2a 대비 2b의 4백엔드(Cranelift JIT, Cranelift AOT, LLVM Release, WASM) 전후 측정으로 3% 이내임을 검증한다.

4백엔드 숨은 인자 전달, 성능·SIMD·GPU 전후 비교, 3단계 `std.mime.from_extension` 이전 및 전체 회귀 검증 결과는 [최종 Windows 검증 보고서](../reports/rfc-0026-final-windows-validation.md)에 기록한다. 초기 2a 기준선 기록은 [2단계 검증 보고서](../reports/rfc-0026-stage-2-windows-validation.md)에 보존한다.

## Related Documents

- [RFC-0026](../rfcs/0026-avocet-stdlib-and-builtin-bindings.md)
- [ADR-0036](0036-stdlib-declarations-as-source.md)
- [표준 라이브러리 선언과 내장 구현의 연결](../design/stdlib/declarations-and-bindings.md)
