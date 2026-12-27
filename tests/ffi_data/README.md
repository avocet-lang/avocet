# FFI 데이터 교차 호출 테스트 픽스처 (`tests/ffi_data`)

C ABI를 통한 **리스트(FFI-5)** 및 **값 전달·반환 구조체(FFI-6)** 교차 호출을 검증하기 위한 테스트 픽스처 디렉터리입니다.

## 파일 구성

| 파일 | 설명 |
| --- | --- |
| [`ffi_data.h`](ffi_data.h), [`ffi_data.c`](ffi_data.c) | 테스트용 C 라이브러리 선언 및 구현. 리스트 읽기·쓰기·`ffi.pin` 보관, 8종 `c_layout` 구조체(정수·부동소수점·혼합·32바이트·2바이트·중첩·포인터 필드·패딩), 레지스터 초과 스택 스필 함수, 진단 검증용 비트필드·고정 배열·공용체 구조체를 포함합니다. |
| [`lists.avo`](lists.avo) | FFI-5 리스트 전달 검증(`const T *` → `[T]`, `T *` → `mut [T]`, 리터럴, `f64`/`bool`, 빈 리스트 non-null, CoW 고유화, `ffi.pin` 고정 후 갱신). |
| [`pinned_lists.avo`](pinned_lists.avo) | `ffi.pin`으로 고정한 리스트를 바꿔도 C가 보관한 버퍼가 바뀌지 않는지 검증(스칼라 원소 타입 전체, 대입·복합 대입·반복문·`mut` 인자·필드 등 변경 형태). |
| [`structs.avo`](structs.avo) | FFI-6 `c_layout` 구조체 값 전달·반환 및 스칼라 혼합·레지스터 스필 검증(Windows x64, System V x86-64, AAPCS64 ABI 대상). |
| [`diagnostics.avo`](diagnostics.avo) | FFI가 컴파일 타임에 거부해야 하는 호출 진단 검증(원소 타입 불일치 `E4001`, 불변 리스트의 `T *` 전달 `E2042`, 비트필드·고정 길이 배열·공용체 멤버). |

## 주의: 단독 `avocet run` 실행 시 링크 오류

`lists.avo`와 `structs.avo`는 `use c "ffi_data.h" as fd`를 사용합니다. `avocet`은 헤더 이름에서 기본 링크 라이브러리(`-lffi_data`)를 추론해 시스템 링커에 전달하지만, 이 디렉터리에는 미리 빌드된 `libffi_data` 바이너리가 포함되어 있지 않습니다.

따라서 라이브러리 없이 단독으로 `avocet run tests/ffi_data/structs.avo`를 실행하면 `cannot find -lffi_data` 오류가 발생합니다. 아래의 자동 테스트로 실행하거나 `ffi_data.c`를 먼저 공유 라이브러리로 빌드한 뒤 `-L` 옵션을 함께 전달해야 합니다.

## 실행 방법

### 1. 자동 테스트 스위트 실행 (권장)

저장소 루트에서 실행합니다. E2E 테스트는 임시 디렉터리에 `ffi_data` 공유 라이브러리를 자동 빌드한 뒤 검증합니다.

```bash
# JIT(test), run, Debug/Release build 및 diagnostics.avo 검증
cargo test -p avocet-cli --test week91_ffi_data_e2e

# LLVM 백엔드의 C 구조체 ABI 일치 검증
cargo test -p avocet-cli --test week96_llvm_c_structs_e2e

# 헤더 스캐너 레이아웃과 호스트 C 컴파일러의 sizeof/_Alignof/offsetof 일치 검증
cargo test -p avocet-ffi --test c_layout_probe
```

### 2. 수동으로 `avocet` 직접 실행

먼저 호스트 플랫폼에 맞게 `ffi_data.c`를 공유 라이브러리로 컴파일한 뒤 `-L`과 `-l ffi_data`를 지정합니다.

- **Linux**

  ```bash
  cc -fPIC -shared -o tests/ffi_data/libffi_data.so tests/ffi_data/ffi_data.c
  avocet -L tests/ffi_data -l ffi_data run tests/ffi_data/lists.avo
  avocet -L tests/ffi_data -l ffi_data run tests/ffi_data/structs.avo
  ```

- **macOS**

  ```bash
  cc -fPIC -dynamiclib -o /tmp/libffi_data.dylib tests/ffi_data/ffi_data.c
  avocet -L /tmp -l ffi_data run tests/ffi_data/structs.avo
  ```

- **Windows (MinGW `gcc`)**

  ```powershell
  gcc -shared -o C:\Temp\ffi_data.dll -Wl,--out-implib,C:\Temp\libffi_data.a tests\ffi_data\ffi_data.c
  avocet -L C:\Temp -l ffi_data run tests\ffi_data\structs.avo
  ```

> `avocet build`로 생성한 실행 파일을 직접 실행할 때는 동적 로더가 라이브러리를 찾을 수 있도록 플랫폼별 검색 경로(`LD_LIBRARY_PATH`, `DYLD_LIBRARY_PATH`, Windows `PATH`)에 빌드 디렉터리를 추가하세요.

### 3. 진단 픽스처 확인

`diagnostics.avo`는 링크 단계까지 가지 않으므로 라이브러리 빌드 없이 바로 확인할 수 있습니다.

```bash
avocet check --error-format ai-json tests/ffi_data/diagnostics.avo
```
