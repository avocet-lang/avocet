# Hotfix: 작업 공간 빌드에서 `std.time.ns` 링크 실패

상태: `completed` | 담당: `Claude` | 작성일: `2026-12-30` | 완료일: `2026-12-30`

## 문제

### 현재 동작

Windows x86-64에서 `std.time.ns`를 호출하는 작업 공간을 빌드하면 호출자 오브젝트를 만든 뒤 링크가 실패한다. 커밋 `f6f00110`에서 `avo`의 Debug 빌드와 아래 두 모듈 재현의 Debug·LLVM Release 빌드에서 확인했다.

### 기대 동작

작업 공간의 모듈에서 `std.time.ns`를 직접 호출하거나 그 결과를 다른 호출의 인자·수신자로 사용해도 실행 파일이 링크된다. 예제는 42나노초에 해당하는 기간 문자열을 출력하고 정상 종료한다.

### 재현

빈 폴더에 다음 세 파일을 만든다. `Avocet.toml`의 패키지 이름은 `ns_min`이다.

```toml
[package]
name = "ns_min"
version = "0.1.0"
edition = "2026"
```

`src/main.avo`에 진입점을 둔다.

```avocet
use worker

fn main() {
    println(worker.show(42))
    worker.wait(0)
}
```

`src/worker.avo`에서 표준 라이브러리를 호출한다.

```avocet
use std.time

pub fn show(x: i64) -> str { return time.ns(x).to_str() }
pub fn wait(x: i64) { time.sleep(time.ns(x)) }
```

매니페스트가 있는 폴더에서 아래 두 명령을 실행한다.

```powershell
avocet build --verbose
avocet build --release --verbose
```

두 명령 모두 종료 코드 `2`와 함께 실패한다. `worker`의 네이티브 오브젝트에서 `avocet_mod_7374642e74696d65_fn_ns`가 미해결 상태로 남아 MSVC 링커가 `LNK2001`과 `LNK1120`을 보고한다. `avo`의 Debug 빌드에서는 `avo.interpreter.interp_std` 오브젝트에서 같은 심볼이 미해결 상태로 남는다. 동일한 `show`와 `wait`를 한 파일에 배치한 최소 사례의 LLVM Release 빌드는 성공했다.

## 영향과 원인

- Windows x86-64 작업 공간의 Debug 빌드와 Cranelift 오브젝트를 링크하는 LLVM Release 빌드에서 재현했다. 다른 운영체제에서는 미검증이다.
- 실패 오브젝트는 `std.time.ns`를 일반 모듈 함수 심볼로 참조한다. [MIR의 `lower_time_call`](../../../crates/avocet-mir/src/cfg_builder.rs)은 `std.time.ns`를 나노초 값 변환으로 하강하는 경로를 갖는다. 하강은 정상이다. 커밋 `24fc9227`이 네 단위 함수를 MIR 산술로 옮기며 Cranelift의 내장 호출 판정에서 뺐는데, 작업 공간 오브젝트는 하강 전의 트리에서 외부 호출을 모으므로 이 호출을 다른 모듈의 함수로 선언했다. `sec`·`ms`·`us`도 같다.
- `time.ns`는 지원되는 표준 라이브러리 호출이다. 최소 재현에 쓰기 시 복사가 없어도 실패하므로 [LLVM 관리 참조 COW 결함](2026-12-30-llvm-wide-record-cow.md)과 독립적으로 검증할 수 있다.

## 범위

### 포함

- 작업 공간의 표준 라이브러리 호출이 MIR 및 네이티브 오브젝트로 하강하는 경로.
- 최소 작업 공간의 Debug·LLVM Release 링크와 실행 회귀, 단일 파일 경로 비교.

### 제외

- `Duration`의 단위 변환, 포화, 범위 검사 의미론 변경.
- 다른 원인으로 발생하는 Windows 링크·실행 오류.

## 관련 계약과 설계

- [Avocet 명세의 표준 라이브러리 및 빌드 규칙](../../spec/avocet-spec.ko.md), [기간 생성 함수의 범위 검사 hotfix](2026-12-28-duration-unit-overflow.md).
- [모듈 심볼 규약](../../design/codegen/abi-lowering.md#모듈-심볼), [Cranelift 작업 공간 오브젝트](../../design/codegen/cranelift.md).
- 기존 회귀는 [워크스페이스 테스트](../../../crates/avocet-cli/tests/packages_workspace_e2e.rs), [표준 시간 라이브러리 테스트](../../../crates/avocet-cli/tests/stdlib_fs_time_e2e.rs)에 있다.

## 수정 계획

1. [x] `avo`와 최소 작업 공간에서 미해결 심볼을 재현한다.
2. [x] 단일 파일과 작업 공간에서 호출의 MIR 종류와 정규화된 이름, 네이티브 오브젝트의 참조 심볼을 비교해 내장 하강을 놓치는 지점을 찾는다.
3. [x] 그 지점에서 표준 라이브러리 호출의 기존 하강 계약을 복원하고 최소 작업 공간을 회귀 테스트에 추가한다.
4. [x] Debug와 LLVM Release의 링크·실행 및 기존 기간 연산 회귀를 확인한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 최소 작업 공간 | `avocet build --verbose`, `avocet build --release --verbose`와 생성된 실행 파일 | 두 빌드가 링크되고 42나노초의 기간을 출력한 뒤 정상 종료 | 통과 |
| 실제 워크스페이스 | `avo`에서 `avocet build --verbose` | `std.time.ns` 미해결 심볼이 없고 Debug 실행 파일이 생성됨 | 통과. Release도 링크됨 |
| 관련 회귀 | `packages_workspace_e2e`, `stdlib_fs_time_e2e`, `edges::duration_units` | 모두 통과 | 통과 |

## 위험과 복구

- 호출 분류를 변경할 때 사용자 정의 모듈의 함수가 내장 호출로 잘못 판정되거나 기존 기간 범위 검사가 우회될 수 있다. 두 경우를 회귀 테스트에 포함한다.
- 회귀가 나면 호출 분류와 하강 변경을 함께 되돌린다.

## 결과

- MIR의 `duration_unit_nanos` 하나가 네 단위 함수를 판정한다. `lower_time_call`과 Cranelift의 `is_native_builtin_import`가 함께 쓴다. 기간의 하강과 범위 검사는 바꾸지 않았다.
- `duration_units_in_a_module_link_in_each_native_profile`이 네 함수와, 이름이 같은 사용자 모듈의 `ns`·`sec`를 Debug와 Release에서 확인한다.
- Windows x86-64에서만 확인했다.
