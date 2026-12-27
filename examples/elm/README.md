# Elm 구조 카운터 예제

Elm의 모델·메시지·갱신 함수 구조를 Avocet으로 구현한 예제입니다. 메시지를 순서대로 적용해 상태를 갱신하고, 상태에서 만든 UI 트리를 텍스트로 출력합니다. 실제 창이나 클릭 가능한 버튼은 만들지 않습니다. C로 작성한 가상 입력 장치도 연결해 별도 스레드의 입력을 FFI 콜백으로 처리합니다.

| 패키지 | 역할 |
| --- | --- |
| [counter](counter/src/main.avo) | `Model`, `Msg`, `update`, `view`와 메시지 재생 |
| [ui](ui/src/lib.avo) | 메시지를 담은 제네릭 UI 트리와 텍스트 렌더링 |
| [device](device/src/lib.avo) | [C 입력 장치](device/native/device.c)의 콜백 등록과 입력 수집 |

`counter`는 `ui`와 `device`에 의존하며, 세 패키지는 [워크스페이스](Avocet.toml)에 등록되어 있습니다. 장치 스레드가 키를 전달하면 등록 스레드가 `ffi.poll_callbacks()`로 콜백을 실행합니다. `+`, `5`, `r`은 각각 1 더하기, 5 더하기, 초기화 메시지가 되고 알 수 없는 키는 무시합니다.

## 준비

- `avocet` CLI와 네이티브 런타임 및 링커가 필요합니다. 저장소에서 준비하는 방법은 [첫 프로그램](../../docs/guides/tutorials/01-getting-started.md#컴파일러-준비)을 참고하세요.
- C 공유 라이브러리를 만들 C 컴파일러가 필요합니다. Windows 명령은 MinGW GCC, Linux와 macOS 명령은 `cc`를 사용합니다.

아래 명령은 모두 이 폴더(`examples/elm`)에서 실행합니다. 먼저 `device` 패키지의 `[native]` 설정이 찾는 위치에 C 라이브러리를 만듭니다.

Windows PowerShell:

```powershell
New-Item -ItemType Directory -Force device/build | Out-Null
gcc -shared -o device/build/elm_device.dll '-Wl,--out-implib,device/build/libelm_device.a' device/native/device.c
$env:PATH = "$(Resolve-Path device/build);$env:PATH"
```

Linux:

```sh
mkdir -p device/build
cc -fPIC -shared -pthread -o device/build/libelm_device.so device/native/device.c
export LD_LIBRARY_PATH="$PWD/device/build${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
```

macOS:

```sh
mkdir -p device/build
cc -fPIC -dynamiclib -o device/build/libelm_device.dylib device/native/device.c
export DYLD_LIBRARY_PATH="$PWD/device/build${DYLD_LIBRARY_PATH:+:$DYLD_LIBRARY_PATH}"
```

환경 변수는 현재 셸에 적용되며, 특히 직접 빌드한 실행 파일이 공유 라이브러리를 찾는 데 필요합니다. 새 셸을 열면 해당 설정을 다시 실행하세요.

## 테스트와 실행

```sh
avocet check --manifest-path Avocet.toml
avocet test --manifest-path Avocet.toml
avocet run --manifest-path Avocet.toml
```

테스트 세 개는 메시지 재생, 장치 이벤트, 렌더링을 확인합니다. `run`의 출력은 다음과 같습니다.

```text
model: total = 42
after device: total = 11
column
  total: 11
  [*+1*]
  [* +5 *]
  [!reset!]
```

첫 상태는 미리 정한 메시지 목록으로 만들고, 두 번째 상태는 `r`, `5`, `5`, `+` 입력을 적용한 결과입니다. 마지막 알 수 없는 키는 무시합니다.

실행 파일을 따로 만들려면 다음과 같이 빌드합니다. Windows에서는 출력 경로에 `.exe`를 붙여 실행하세요.

```sh
avocet build --manifest-path Avocet.toml -o device/build/counter
./device/build/counter
```
