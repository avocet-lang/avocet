# Hotfix: LLVM Release가 C 구조체 포인터의 필드 읽기를 거부함

상태: `completed` | 담당: `미정` | 작성일: `2026-12-28` | 완료일: `2026-12-28`

## 문제

### 현재 동작

`ffi.Ptr<S>` 값의 필드를 `p.field`로 읽는 함수는 `check`와 Debug 빌드를 통과하지만 `--release`에서 실패한다.

```text
error: AOT build failed: LLVM Release cannot lower 1 of 1 functions:
  1  operation 'ffi.read_field': main
```

### 기대 동작

[명세 7.1절](../../spec/avocet-spec.ko.md#71-c-ffi-use-c)이 허용하는 스칼라와 포인터 필드 읽기가 LLVM Release에서도 Debug와 같은 결과를 낸다.

### 재현

`typedef struct { int32_t a; int32_t b; } S;`와 `const S *make(void);`를 선언한 헤더 `c.h`를 사용한다.

```avocet
use c "c.h" as k

pub fn main() {
    match ffi { k.make() } {
        Some(p) => println(p.a)
        None => println("null")
    }
}
```

2026-12-28에 Windows x86-64의 `avocet` 0.1.7 빌드에서 확인했다. `run`은 실행되고 `run --release`는 위 오류로 실패한다. 당시 헤더에는 [조건부 선언](../2026-12-28-c-header-conditionals.md)도 있었다. Linux에서는 실행하지 않았다.

## 영향과 원인

- 영향받는 사용자·기능·타깃: C가 반환한 구조체 포인터의 필드를 Avocet에서 읽는 Release 빌드. `--allow-cranelift-fallback`으로 우회할 수 있다.
- 원인 판단: LLVM 하강에 `ffi.read_field`가 없다.
- 근거: 위 진단. 소스에서 `read_field`는 [Cranelift 백엔드](../../../crates/avocet-codegen-cranelift/src/jit_ffi.rs)와 [HIR 하강](../../../crates/avocet-hir/src/lower/ffi.rs)에만 있고 `avocet-codegen-mlir`에는 없다.
- 명세상 제한인지 구현 결함인지: 백엔드 구현 누락. 명세는 백엔드에 따른 차이를 두지 않는다.

## 범위

### 포함

- `ffi.Ptr<S>`의 스칼라 필드와 포인터 필드 읽기의 LLVM 하강

### 제외

- 필드 쓰기, 공용체와 비트필드
- 헤더 갈래의 선택. [조건부 컴파일 수정](../2026-12-28-c-header-conditionals.md)에서 다룬다.

## 관련 계약과 설계

- 명세: 변경 없음
- 설계 또는 ADR: [ABI 하강](../../design/codegen/abi-lowering.md), [LLVM 백엔드](../../design/codegen/llvm.md)
- 기존 회귀 테스트·사례: LLVM Release에서 필드를 읽는 사례는 찾지 못했다. 구현 전에 다시 확인한다.

## 수정 계획

1. [x] Cranelift의 필드 타입별 읽기와 null 포인터 변환을 확인한다.
2. [x] LLVM에 같은 하강을 구현한다. C 메모리 접근에 리스트용 TBAA를 붙이지 않는다.
3. [x] JIT, Debug, Release를 비교하는 회귀 테스트를 추가한다.
4. [x] 관련 설계와 이 계획의 결과를 갱신한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 재현 사례 | `run`, `run --release`, 엄격한 `build --release` | 두 결과가 같고 Cranelift 전환이 없음 | Windows x86-64 통과 |
| 필드 타입 | 정수 폭과 부호, 실수, `bool`, null과 null이 아닌 포인터 | JIT, Debug, Release의 결과가 같음 | Windows x86-64 통과 |
| 관련 회귀 | `cargo nextest run --offline -p avocet-codegen-mlir`, `cargo nextest run --offline -p avocet-cli --test ffi_lists_and_structs_e2e` | 모두 통과 | Windows: MLIR 49개, CLI 6개 통과 |
| 포맷·문서 검사 | `cargo fmt --check`, `python tools/check-docs.py` | 통과 | Windows 통과 |
| Clippy | `cargo clippy --offline -p avocet-codegen-mlir -p avocet-cli --all-targets` | 통과 | Windows 통과(경고 0건) |

## 위험과 복구

- 회귀 가능성이 있는 영역: 필드의 정렬, 부호 확장, 포인터 필드의 `none` 변환
- 실패 시 복구 또는 변경 되돌리기: 새 하강을 되돌리면 지금의 빌드 오류로 돌아간다.
- 배포 순서나 호환성 제약(해당 시): [0.1.9-w4](../../roadmap/schedule-0.1.9.md)에 배정했다. 하강은 [헤더 조건부 컴파일 수정](../2026-12-28-c-header-conditionals.md)과 독립적이다. 조건부 선언의 배치 검증은 그 수정이 필요하다.

## 결과

HIR이 전달한 오프셋과 저장 폭으로 LLVM이 C 메모리를 읽는다. 포인터는 null을 `none`으로 표현하고, C 호출 뒤 재읽기와 필드 load의 메타데이터 부재를 검사한다. 조건부 선언이 없는 테스트 헤더를 사용했다. Windows x86-64에서 새 테스트 및 `ffi_lists_and_structs_e2e` 6개가 통과했다. clippy도 통과했다. Linux와 전체 작업 공간 테스트는 실행하지 않았다.

이후 관련 범위의 회귀를 통과했다. [회귀 검증](../../reports/release-validation/0.1.8-hotfix-regression-2.md)
