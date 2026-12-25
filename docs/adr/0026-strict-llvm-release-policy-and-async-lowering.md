---
title: 호스트 Release 빌드를 기본 fail-closed LLVM으로 전환하고 명시적 Cranelift 폴백 옵션을 둔다
id: ADR-0026
type: adr
status: active
implementation: complete
since: v0.1.7
last-reviewed: 2026-12-25
related: [ADR-0003, ADR-0025, DESIGN-CG-004, RFC-0003]
---

# ADR-0026: 호스트 Release 빌드를 기본 fail-closed LLVM으로 전환하고 명시적 Cranelift 폴백 옵션을 둔다

## Context

`avocet build --release`와 `avocet run --release`는 초기 도입 이후 LLVM 도구(`clang`/`llc`)가 없거나 함수 하나라도 LLVM으로 하강할 수 없으면 경고만 내고 Cranelift로 자동 전환했다. `0.1.7-w8`에서 모든 동기 실행 픽스처(`tests/ui/pass` 동기 폴백 0건)와 Map·`std.json`·`std.time`의 LLVM 하강을 마쳤고, `0.1.7-w9`에서 `async`/`task.scope` 코루틴까지 LLVM 하강이 완료되면 일반 프로그램의 호스트 Release 빌드는 Cranelift 폴백 없이 실행할 수 있다.

계속 자동 전환을 기본값으로 두면 다음 문제가 남는다.

1. Release 빌드 명령이 성공(종료 코드 0)했는데도 실제로는 최적화되지 않은 Cranelift 코드가 실행되어 성능 목표와 실제 백엔드가 어긋난다.
2. LLVM 도구 미설치나 새로 도입된 미지원 연산이 경고 속에 묻혀 CI나 배포 환경에서 회귀로 감지되지 않는다.
3. 반면, Cranelift와 LLVM 사이의 ABI 정합성을 검증하는 혼합 백엔드 테스트·ASAN 감사나, 아직 LLVM 하강이 없는 일부 경계 구문(예: `i32` 직접 보간, 다중 `impl` 동명 메서드) 및 LLVM 도구가 없는 환경에서는 명시적 탈출구가 여전히 유용하다.

## Decision

1. **호스트 네이티브 실행 파일 Release의 기본 fail-closed 정책:** `avocet build --release`와 `avocet run --release`는 호스트 네이티브 실행 파일을 빌드할 때 기본적으로 100% LLVM 하강을 요구한다.
   - 시스템에서 LLVM 컴파일러(`clang`/`llc`)를 찾지 못하면 Cranelift로 전환하지 않고 종료 코드 `2`로 실패한다. 오류 메시지에는 탐색 순서(`AVOCET_LLVM_CLANG`, `PATH`, Windows 기본 경로)와 설치·설정 안내를 함께 출력한다.
   - 하나 이상의 구체 함수·메서드가 LLVM으로 하강되지 못하면 Cranelift로 전환하지 않고 종료 코드 `2`로 실패한다. 오류 메시지에는 원인별 함수 목록(`--verbose` 시 전체 나열)과 `--allow-cranelift-fallback` 또는 Debug 빌드 안내를 출력한다.
2. **명시적 탈출구 `--allow-cranelift-fallback`:** `build`와 `run`에 `--allow-cranelift-fallback` 옵션을 추가한다. 이 옵션을 명시적으로 전달한 경우에만 기존 혼합(함수 단위 LLVM + Cranelift) 및 전체 Cranelift 폴백 동작을 경고와 함께 허용한다.
3. **교차 컴파일 및 `--emit-obj` 범위 유지:** 비호스트 교차 타깃(`--target <비호스트> --release`)과 `--emit-obj --release`는 기존 Cranelift 오브젝트 방출 경로를 유지한다. 추후 교차 타깃 LLVM 오브젝트 방출과 호스트 `--emit-obj` LLVM 지원이 갖춰지면 별도 ADR로 범위를 확장한다.
4. **`async` 코루틴과 구조적 동시성의 LLVM 하강:** `async fn`은 외부 호출 규약을 동기 함수와 동일하게 유지하고, 스택 프레임(`[result, state, locals..., temps...]`)과 `__poll(ptr) -> i64` 상태 기계를 생성해 `avocet_task_run`으로 구동한다. 지역 변수와 임시 값을 프레임 슬롯에 직접 배치해 `task.sleep_ms` 정지 지점에서 별도 spill/reload 없이 상태를 보존한다. `task.scope`, `task.spawn`, `task.timeout`, `task.__await`, `task.__cancel`, `task.is_cancelled`, `promote_atomic`(`ReleasePlan` 기반)은 Cranelift `jit_task`와 동일한 `avocet_task_*` 런타임 ABI를 호출한다.

## Alternatives

- **탈출구 없이 완전 제거:** 구현은 단순하지만, 혼합 백엔드 ABI 경계·ASAN 검증(`map_mixed`, `storage_matrix_ret` 등)과 LLVM 미설치 환경의 임시 우회 경로가 모두 사라진다.
- **LLVM 미설치·0함수 하강일 때만 실패하고 부분 폴백은 경고 유지:** 핫 함수 하나가 조용히 Cranelift로 떨어져도 성공으로 끝나므로 Release 성능 보장이 약하다.
- **`--emit-obj --release`까지 즉시 LLVM 전환:** 현재 `simd_benchmarks_e2e` 등 기존 `--emit-obj` 경로의 계약을 함께 변경해야 하므로 범위가 커진다. 호스트 실행 파일 Release에 집중하고 별도 단계로 분리한다.

## Consequences

- **얻는 것:** 호스트 `--release` 빌드가 성공하면 모든 사용자 함수가 실제 LLVM `-O3`로 컴파일되었음이 보장된다. LLVM 도구 부재·미지원 연산이 즉시 오류로 드러나고, `--allow-cranelift-fallback`으로 혼합 백엔드 ABI·ASAN 테스트 자산도 그대로 유지한다.
- **치르는 비용:** LLVM 도구가 없는 환경에서 `avocet build --release`를 실행하던 사용자는 `clang`/`llc`를 설치하거나 `--allow-cranelift-fallback`(또는 Debug 빌드)을 명시해야 한다. 기존 혼합 백엔드 테스트들은 `--allow-cranelift-fallback`을 전달하도록 갱신한다.
- **재검토 조건:** 비호스트 교차 타깃 LLVM 오브젝트 방출이나 `--emit-obj` LLVM 경로를 완성하면 3항을 확장하고, 모든 경계 구문이 LLVM으로 완전히 이관된 뒤에는 `--allow-cranelift-fallback`의 유지 여부를 재검토한다.

## Related Documents

- [ADR-0003: Cranelift와 LLVM을 함께 사용한다](0003-dual-native-backend.md)
- [ADR-0025: ReleasePlan 단일화](0025-unified-value-storage-and-release.md)
- [LLVM Release 설계](../design/codegen/llvm.md)
- [CLI 레퍼런스](../reference/cli.md)
