# Hotfix: 라이브러리 패키지 빌드 정식 지원 (`avocet build` / `--release`)

상태: `complete` | 담당: `Antigravity` | 작성일: `2026-12-26`

## 문제

### 현재 동작

`Avocet.toml`에 `entry = "src/lib.avo"`를 선언한 라이브러리 패키지(`fn main()` 없음) 디렉터리에서 `avocet build`를 실행하면, `avocet check`가 오류·경고 0건으로 통과하는 유효한 패키지임에도 빌드가 종료 코드 2로 실패한다.

Windows x86_64의 `C:\avocet\gui`(`gui` 0.0.1, `entry = "src/lib.avo"`, `exports` 17개 모듈)에서 관찰한 결과는 다음과 같다.

```text
$ avocet check
ok: 0 errors, 0 warnings

$ avocet build
error: workspace AOT build failed: cannot build executable for package 'gui': no 'fn main()' entry point found
note: native libraries: avogui (gui); library directories: C:\avocet\gui\native\build\windows\lib
```

`avocet build --release`는 전체 989개 함수에 대한 MLIR 분석과 LLVM `-O3` 컴파일을 모두 수행하고 경고까지 출력한 뒤 같은 오류(종료 코드 2)로 끝난다. 반면 `avocet build --emit-obj`는 성공하지만(`Built [debug] C:\avocet\gui\target\debug\gui.obj`), 진입 모듈 1개의 오브젝트만 기록하고 `--release --emit-obj`는 LLVM을 쓰지 않고 Cranelift로 대체된다.

### 기대 동작

라이브러리 패키지(`fn main()`이 없는 단일 패키지 또는 `-p <lib>`로 선택한 작업 공간 라이브러리 구성원)에서 `avocet build`와 `avocet build --release`가 정식 지원되어야 한다.

- **Debug (`avocet build`):** Cranelift AOT로 라이브러리의 전체 모듈(진입 모듈, 내부·`exports` 하위 모듈, 의존 모듈)을 `require_main: false`로 컴파일하고 `target/debug/cranelift-objects/` 함수 캐시를 갱신하며, 모든 모듈 오브젝트를 묶은 정적 라이브러리 산출물(Windows `target/debug/<패키지>.lib`, Unix `target/debug/lib<패키지>.a`)을 생성한다.
- **Release (`avocet build --release`):** LLVM `-O3`(`clang` / `llc`)로 지원하는 모든 함수·모듈을 컴파일하고 미지원 함수만 Cranelift로 컴파일하며(기존 혼합 Release와 동일한 규칙 및 폴백 경고), `target/release/llvm-objects/`와 `target/release/cranelift-objects/` 객체 캐시를 갱신한 뒤 모든 Cranelift·LLVM 오브젝트를 묶은 정적 라이브러리 산출물(Windows `target/release/<패키지>.lib`, Unix `target/release/lib<패키지>.a`)을 생성한다.
- **작업 공간 빌드 캐시 및 진단:** 라이브러리 산출물에도 `<출력>.avocet-cache`를 기록·재사용하며, 경고·`LLVM -O3`·`cranelift-cache`·`llvm-cache` 요약과 `--error-format ai-json` 출력을 실행 파일 빌드와 같은 형식으로 제공한다.
- **`avocet run` 구분:** `avocet run`은 여전히 실행 가능한 `fn main()`을 요구하며, 라이브러리 패키지에서는 코드 생성 전에 즉시 오류를 보고하고 링크 실패 전용 `note: native libraries:`를 출력하지 않는다.

### 재현

최소 독립 재현은 `avocet pkg init --lib`로 만든 다중 모듈 라이브러리 패키지에서도 동일하게 발생한다.

```toml
# Avocet.toml
[package]
name = "sample_lib"
version = "0.1.0"
edition = "2026"
entry = "src/lib.avo"
exports = ["util"]
```

```avocet
// src/lib.avo
use util

pub fn answer() -> i64 {
    return util.base() + 1
}
```

```avocet
// src/util.avo
pub fn base() -> i64 {
    return 41
}
```

```sh
avocet check
avocet build
avocet build --release
```

`C:\avocet\gui` 실제 환경(Windows x86_64, `Avocet 0.1.6` 개발 빌드)에서의 수정 전 관찰 결과:

- `avocet check`: 종료 코드 0, `ok: 0 errors, 0 warnings`.
- `avocet build`: 종료 코드 2, `error: workspace AOT build failed: cannot build executable for package 'gui': no 'fn main()' entry point found` + `note: native libraries: avogui (gui); library directories: C:\avocet\gui\native\build\windows\lib`.
- `avocet build --release`: LLVM Release 경고(`10 of 989 functions`) 출력 후 종료 코드 2, 동일 오류.
- `avocet build --emit-obj`: 종료 코드 0, `Built [debug] C:\avocet\gui\target\debug\gui.obj` (`1038848 bytes`, `cranelift-cache=3838/4858`).

## 영향과 원인

- **영향받는 사용자·기능·타깃:** `avocet pkg init --lib` 또는 `entry = "src/lib.avo"`로 구성된 모든 라이브러리 패키지(단일 패키지 및 `-p <lib>`로 지정한 작업 공간 라이브러리 구성원)의 네이티브 `avocet build` / `avocet build --release`.
- **원인 판단:**
  1. **라이브러리 빌드 모드 부재:** [select_entry_package](../../../crates/avocet-pkg/src/lib.rs#L360-L407)는 단일 패키지(`all_members.len() == 1`)이면 `has_main_entry == false`인 라이브러리 패키지(`gui`)를 그대로 진입 패키지로 반환하지만, [run_build](../../../crates/avocet-cli/src/main.rs#L2128-L2267)는 패키지가 라이브러리인지 구분하지 않고 무조건 실행 파일(`target/<profile>/<name>.exe`, `emit_object_only: false`) 빌드를 시도한다.
  2. **실행 진입점 강제:** [compile_project_objects](../../../crates/avocet-codegen-cranelift/src/linker.rs#L355)가 진입 모듈에 `require_main: is_entry && !opts.emit_object_only`를 `true`로 넘기고, [compile_module_object](../../../crates/avocet-codegen-cranelift/src/aot.rs#L587-L591)가 `fn main()`이 없으면 전체 모듈 컴파일(Release에서는 989개 함수 MLIR/LLVM 컴파일까지) 뒤에 실패한다.
  3. **정적 라이브러리 아카이빙 경로 부재:** [build_project_native](../../../crates/avocet-codegen-cranelift/src/linker.rs#L510-L620)는 실행 파일 링크와 진입 모듈 1개만 저장하는 `--emit-obj`만 지원하며, 다중 모듈(Cranelift + LLVM 혼합 오브젝트 포함)을 정적 아카이브(`.lib` / `.a`)로 묶는 경로가 없다.
  4. **오류 진단 부정확:** [main.rs](../../../crates/avocet-cli/src/main.rs#L2264-L2266)가 모든 AOT 실패에 `native_failure_note()`를 무조건 출력해 링크가 실행되지 않은 오류에서도 네이티브 라이브러리 링크 실패처럼 보인다.
- **명세상 제한인지 구현 결함인지:** [매니페스트 표준](../../spec/package-manifest.ko.md#2-package)은 라이브러리 패키지(`entry = "src/lib.avo"`, `exports`)를 정식 패키지 형태로 정의하고 있으며, `avocet build`가 라이브러리 패키지를 빌드하지 못하는 것은 **라이브러리 빌드 경로 및 산출물 생성 구현 누락**이다.

## 범위

### 포함

- **라이브러리 패키지 판별 및 출력 경로 규칙:**
  - `entry_pkg`에 `fn main()`이 없고(`!entry_pkg.has_main_entry`), `--emit-obj`·WASM 타깃이 아닌 네이티브 패키지/작업 공간 빌드에서 라이브러리 빌드 모드를 선택한다.
  - 기본 출력 경로: Windows(MSVC) `target/<profile>/<pkg>.lib`, Unix `target/<profile>/lib<pkg>.a` (`-o <PATH>`로 재정의 가능).
  - 실행 파일이 있는 패키지가 1개 이상인 다중 구성원 작업 공간의 기존 자동 선택 규칙(`--package`, `default-member`, 유일한 `fn main()` 구성원)은 유지한다.
- **Debug(Cranelift) 및 Release(LLVM) 전체 모듈 컴파일과 객체 캐시 갱신:**
  - Debug: `require_main: false`, `emit_c_main: false`로 모든 모듈을 Cranelift AOT로 컴파일하고 `target/debug/cranelift-objects/` 캐시를 갱신·정리한다.
  - Release: 기존 혼합 Release 경로([build_with_profile](../../../crates/avocet-cli/src/main.rs#L3300-L3430))를 라이브러리 빌드에도 그대로 사용해 지원하는 함수·모듈을 LLVM `-O3`로, 나머지 함수만 Cranelift로 컴파일하고 `target/release/llvm-objects/`와 `target/release/cranelift-objects/`를 모두 갱신한다(LLVM 미설치·교차 타깃 등 기존 대체 조건 유지).
  - `--emit-llvm-ir <PATH>`도 라이브러리 패키지 Release 빌드에서 정상 동작한다.
- **정적 라이브러리 산출물 아카이빙:**
  - 모든 모듈의 Cranelift 오브젝트와 (Release 시) LLVM 오브젝트를 하나의 정적 라이브러리(`.lib` / `.a`)로 묶는다.
  - 아카이버 전략은 구현 착수 전 Windows(`lib.exe` / `llvm-lib` / `llvm-ar` 또는 내장 COFF/ar 작성기)와 Unix(`ar rcs` / `llvm-ar`)의 도구 가용성과 심볼 테이블 요건을 확인해 외부 도구 의존을 최소화하면서 호스트·교차 타깃에서 안정적으로 동작하는 방식으로 확정한다.
- **작업 공간 빌드 캐시·런타임 파일·진단 정리:**
  - [workspace_build_cache](../../design/tooling/workspace-build-cache.md) 지문에 빌드 산출물 종류(실행 파일 vs 라이브러리 아카이브 vs `--emit-obj`)를 반영하고, 라이브러리 산출물에도 `<출력>.avocet-cache` 재사용과 경고 재출력을 적용한다.
  - `[native]` `runtime-files`가 있으면 라이브러리 산출물 옆에도 복사할지 또는 실행 파일에만 복사할지 기준을 확정해 문서에 명시한다.
  - `avocet run`은 라이브러리 패키지에서 코드 생성 전에 즉시 실패하도록 정리하고, `native_failure_note()`는 실제 링크 실패 시에만 출력한다.
- **문서 동기화:** [CLI 레퍼런스](../../reference/cli.md), [`avocet build` 가이드](../../guides/avocet-build.md), [작업 공간 빌드 캐시 설계](../../design/tooling/workspace-build-cache.md), [영속 객체 캐시 설계](../../design/codegen/object-cache.md), [매니페스트 표준](../../spec/package-manifest.ko.md)을 변경된 계약에 맞게 갱신한다.

### 제외

- 언어 문법, 타입 시스템, MIR/Perceus 의미론 변경.
- 동적 공유 라이브러리(`.dll`/`.so`/`.dylib`) 생성이나 외부 C/Rust 링킹용 안정 C ABI 규격 신설(필요 시 별도 RFC).
- 단일 `.avo` 파일의 `--emit-obj` 동작 변경 및 `avocet run`의 `fn main()` 요구 완화.
- WASM 라이브러리 패키지 컴포넌트 생성 방식 변경.

## 관련 계약과 설계

- 명세: [매니페스트 표준](../../spec/package-manifest.ko.md#2-package), [압축 명세](../../spec/avocet-spec.ko.md).
- CLI·가이드: [CLI 레퍼런스](../../reference/cli.md#build와-run), [`avocet build` 가이드](../../guides/avocet-build.md), [`avocet pkg` 가이드](../../guides/avocet-pkg.md).
- 설계·ADR: [작업 공간 빌드 캐시 설계](../../design/tooling/workspace-build-cache.md), [영속 객체 캐시 설계](../../design/codegen/object-cache.md), [LLVM Release 설계](../../design/codegen/llvm.md), [ADR-0022](../../adr/0022-build-and-run-diagnostic-reports.md), [ADR-0023](../../adr/0023-persistent-object-cache.md).
- 기존 회귀 테스트: [packages_workspace_e2e.rs](../../../crates/avocet-cli/tests/packages_workspace_e2e.rs), [packages_object_cache_e2e.rs](../../../crates/avocet-cli/tests/packages_object_cache_e2e.rs), [cli_attributes_e2e.rs](../../../crates/avocet-cli/tests/cli_attributes_e2e.rs), [cli_aot_e2e.rs](../../../crates/avocet-cli/tests/cli_aot_e2e.rs).

## 수정 계획

1. [x] 아카이버 구현 방식(Windows `lib.exe`/`llvm-lib`/`llvm-ar`, Unix `ar rcs`/`llvm-ar`, `AVOCET_AR` 재정의), 정적 아카이브 내 심볼 테이블·멤버 이름 충돌 방지(`clif_<idx>_<mod>` / `llvm_<idx>`), `runtime-files` 복사 정책(실행 파일 전용), `workspace_build_cache` 지문 갱신(`avocet-cli-build-cache-v8-static-lib`)을 확정하고 관련 설계·가이드·레퍼런스 문서를 갱신한다.
2. [x] 다중 모듈·단일 모듈 라이브러리 패키지(단일 패키지, 작업 공간 `-p <lib>`, `[native]` 선언 포함)에 대해 Debug(`avocet build`), Release(`avocet build --release`), 캐시 적중·증분 재컴파일, `avocet run` 거부를 검증하는 회귀 테스트([packages_library_build_e2e.rs](../../../crates/avocet-cli/tests/packages_library_build_e2e.rs))를 추가한다.
3. [x] `BuildOptions`에 `BuildArtifactKind::{Executable, StaticLibrary, ObjectFile}`를 도입하고 `linker.rs`의 정적 아카이브 생성 경로(`archive_static_library`)를 구현해 Debug(Cranelift 전체 모듈)와 Release(LLVM + Cranelift 혼합 전체 모듈) 모두 `require_main: false`, `emit_c_main: false`로 모든 모듈을 컴파일·캐싱하고 아카이브 산출물을 생성하도록 수정한다.
4. [x] `avocet-cli`(`run_build_dispatch`, `default_workspace_output`, `workspace_build_cache`, `build_project_with_profile`, `run_aot_dispatch`)에서 라이브러리 패키지의 출력 경로, 빌드 캐시, `LLVM -O3`/`cranelift-cache`/`llvm-cache` 요약, `--error-format ai-json`, `avocet run` 조기 거부 및 `native_failure_note()` 조건을 정리한다.
5. [x] 최소 라이브러리 회귀 테스트, `C:\avocet\gui` 실제 저장소(`avocet build`, `avocet build --release --verbose`, 재실행 캐시 적중, `avocet run` 거부), Windows 아카이버 3종(`llvm-lib`, `llvm-ar`, MSVC `lib.exe`), 기존 작업 공간·객체 캐시·LLVM 회귀 테스트 및 문서 검사를 실행하고 결과를 아래에 기록한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 원인 특정 | `C:\avocet\gui`의 `avocet check` / `build` / `build --release` / `build --emit-obj` 실행 및 소스 추적 | 실패 경로(`select_entry_package` → `run_build` → `linker.rs:355` → `aot.rs:587`)와 정적 아카이브 경로 부재 특정 | 통과 |
| Debug 라이브러리 빌드 | 최소 다중 모듈·단일 모듈 라이브러리(`library_package_build_e2e`) 및 `C:\avocet\gui`에서 `avocet build` | 종료 코드 0, 전체 모듈 Cranelift 컴파일, `target/debug/cranelift-objects/` 갱신, `target/debug/<pkg>.lib`(또는 `lib<pkg>.a`) 생성 및 유효한 아카이브 멤버/심볼 확인 | 통과 (`gui.lib` 1,142,486 bytes, `cranelift-objects` 19팩; Windows `llvm-lib`·`llvm-ar`·MSVC `lib.exe` 모두 검증) |
| Release 라이브러리 빌드 | `AVOCET_TEST_REQUIRE_LLVM=1` 하에 최소 다중 모듈·단일 모듈 라이브러리 및 `C:\avocet\gui`에서 `avocet build --release --verbose` | 종료 코드 0, `LLVM -O3:`로 지원 함수·모듈 컴파일, `target/release/llvm-objects/` 및 `cranelift-objects/` 갱신, `target/release/<pkg>.lib`(또는 `lib<pkg>.a`) 생성 | 통과 (`gui.lib` 813,990 bytes, `LLVM -O3` `llvm-fns=979/989`, `llvm-modules=13/19`, `llvm-objects` 17팩 + `cranelift-objects` 19팩) |
| 캐시·증분 재사용 | 변경 없는 재빌드, `@deprecated` 경고 재출력, 단일 모듈 본문 변경 후 Debug/Release 재빌드 (`library_package_build_e2e`, `C:\avocet\gui`) | 무변경 시 `Reused cached` 적중 및 경고 재출력, 부분 변경 시 `cranelift-cache` / `llvm-cache` 재사용 확인 | 통과 (`Reused cached [debug|release] build`, 부분 `cranelift-cache`·`llvm-cache` 재사용 확인) |
| `avocet run` 및 진단 | 라이브러리 패키지에서 `avocet run`, 실행 패키지에서 기존 `build`/`run`, `--error-format ai-json` | `avocet run`은 코드 생성 전에 명확히 거부(`note: native libraries:` 없음), 실행 패키지와 `ai-json` 무회귀 | 통과 (`C:\avocet\gui` 및 E2E에서 종료 코드 2, 조기 거부, `ai-json` ok) |
| 관련 회귀 | `cargo test -p avocet-pkg`; `cargo test -p avocet-codegen-cranelift`; `cargo test -p avocet-codegen-mlir`; `cargo test -p avocet-cli --test library_package_build_e2e --test pkg_workspace_e2e --test aot_cli_e2e --test object_cache_cli_e2e --test attributes_cli_e2e` (`AVOCET_TEST_REQUIRE_LLVM=1`) | 관련 테스트 모두 통과 | 통과 (`avocet-pkg` 31, `avocet-codegen-cranelift` 44, `avocet-codegen-mlir` 46, `library_package_build_e2e` 4, `pkg_workspace_e2e` 15, `aot_cli_e2e`, `object_cache_cli_e2e` 12, `attributes_cli_e2e` 20; Linux/macOS `ar` 경로는 호스트 미보유로 미실행) |
| 포맷·문서 검사 | `rustfmt --edition 2024 --check ...`, `.venv\Scripts\python.exe tools/check-docs.py`, `git diff --check` | 포맷·문서·공백 오류 없음 | 통과 |

## 위험과 복구

- **회귀 가능성이 있는 영역:**
  - 다중 구성원 작업 공간의 진입 패키지 자동 선택(`select_entry_package`)과 실행 패키지 빌드 경로.
  - Windows MSVC `lib.exe` 미탐지 환경(일반 PowerShell 등)에서의 아카이브 생성 실패 가능성 — `llvm-ar`/`llvm-lib` 또는 표준 `ar` 포맷 직접 생성 가능성을 구현 전에 확인해 환경 의존성을 낮춘다.
  - Release 혼합 빌드에서 동일 모듈의 Cranelift 오브젝트와 LLVM 오브젝트를 한 아카이브에 넣을 때 아카이브 멤버 이름이 겹치지 않도록 고유한 멤버 이름(`mod_<m>_clif.obj`, `mod_<m>_llvm.obj`)을 부여해야 한다.
  - `workspace_build_cache` 키와 형식 번호가 실행 파일·라이브러리·`--emit-obj`를 혼동하지 않아야 한다.
- **실패 시 복구:** 라이브러리 빌드 분기와 아카이버 경로를 `BuildArtifactKind::StaticLibrary`로 격리하므로 회귀 발견 시 해당 경로만 되돌릴 수 있다.

## 결과

- `avocet-codegen-cranelift`에 `BuildArtifactKind::{Executable, StaticLibrary, ObjectFile}`와 `archive_static_library`를 추가해 Debug(Cranelift 전체 모듈)와 Release(LLVM `-O3` + Cranelift 혼합 전체 모듈) 모두 `require_main: false`, `emit_c_main: false`로 컴파일·객체 캐싱 후 정적 라이브러리 아카이브(`.lib`/`.a`)를 생성하도록 구현했다.
- `avocet-cli`에서 매니페스트 라이브러리 패키지의 출력 경로(`target/<profile>/<pkg>.lib` / `lib<pkg>.a`), 작업 공간 빌드 캐시(`avocet-cli-build-cache-v8-static-lib`, `AVOCET_AR` 포함), 단일·다중 모듈 라이브러리 Release LLVM 경로, `avocet run` 조기 거부 및 `native_failure_note()` 조건을 정리했다.
- `avocet-pkg`의 `has_main_entry` 판정이 `//` 주석 안의 `fn main(`에 오탐하지 않도록 수정했다.
- `C:\avocet\gui` 실제 저장소에서 Debug(`gui.lib` 1,142,486 bytes, 19팩), Release(`gui.lib` 813,990 bytes, `LLVM -O3` `979/989` 함수, 17 LLVM 팩 + 19 Cranelift 팩), 캐시 적중, `avocet run` 조기 거부(종료 코드 2, `note: native libraries:` 없음)를 검증했다. Windows 호스트에서 `llvm-lib`, `llvm-ar`, MSVC `lib.exe` 3종을 검증했고, Linux/macOS 호스트 `ar` 실행은 Windows 환경 제약으로 미실행 상태로 남았다.
