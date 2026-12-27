# WASM 예제: 단어 빈도

텍스트에서 자주 나온 단어를 세는 패키지입니다. 같은 소스를 네이티브 프로그램으로 실행하고, WASM으로 빌드해 Wasmtime, Python, 웹 브라우저에서 사용합니다.

| 파일 | 내용 |
| --- | --- |
| [Avocet.toml](Avocet.toml) | 패키지 매니페스트 |
| [src/main.avo](src/main.avo) | 공개 함수 `top_words`, 결과를 출력하는 `main`, 인라인 테스트 |
| [host.py](host.py) | 컴포넌트의 `top_words`를 호출하는 Python 호스트 |
| [web/](web/index.html) | 코어 모듈의 `top_words`를 호출하는 웹 페이지 |
| [sample.txt](sample.txt) | 호스트에 넘길 텍스트 |

`top_words`는 `Map`으로 단어를 세고 레코드 리스트를 반환합니다. 단어는 공백으로 나누고 소문자로 바꾸며, 문장 부호는 떼지 않습니다.

## 준비

- `avocet` 컴파일러. 저장소에서 빌드하려면 루트에서 `cargo build --release -p avocet-cli -p avocet-rt`를 실행하고 `target/release`를 `PATH`에 추가합니다.
- [Wasmtime](https://wasmtime.dev/) CLI. 컴포넌트를 실행할 때 필요합니다.
- Python 3. [Python에서 호출하기](#python에서-호출하기)에는 `wasmtime` 패키지도 필요하고, [웹 브라우저에서 실행하기](#웹-브라우저에서-실행하기)에서는 웹 서버로만 씁니다.
- 최신 웹 브라우저. 웹 페이지를 열 때 필요합니다.

WASM 빌드에는 LLVM이나 링커가 필요하지 않습니다. 네이티브 `avocet run`에는 C 링커(`cc` 등)가 필요합니다. 아래 명령은 모두 이 폴더(`examples/wasm/words`)에서 실행합니다.

## 네이티브로 확인하기

```sh
avocet test .
avocet run .
```

테스트 두 개가 통과하고 `run`은 다음을 출력합니다.

```text
the: 4
bird: 2
sea: 2
```

## WASM으로 빌드하기

```sh
avocet check --target wasm32-wasip2 .
avocet build --target wasm32-wasip2 .
```

`check`는 WASM에서 쓸 수 없는 기능을 빌드 전에 `E4017`로 알려 줍니다. `build`는 `target/wasm32-wasip2/`에 세 파일을 만듭니다.

| 파일 | 용도 |
| --- | --- |
| `word-count.component.wasm` | WASI 0.2 컴포넌트. Wasmtime과 Python에서 사용합니다. |
| `word-count.wasm` | 코어 모듈. 웹 브라우저에서 사용합니다. |
| `word-count.wit` | 공개 함수의 인터페이스 정의 |

## Wasmtime으로 실행하기

```sh
wasmtime run target/wasm32-wasip2/word-count.component.wasm
```

컴포넌트의 `main`이 실행되어 네이티브와 같은 세 줄을 출력합니다.

## Python에서 호출하기

`word-count.wit`에는 `main.avo`의 공개 함수가 다음과 같이 나옵니다. 이름은 WIT 규칙에 따라 `top_words`에서 `top-words`로 바뀝니다.

```wit
package avocet:main@0.1.0;

interface exports {
    record word-count {
        word: string,
        count: s64,
    }

    top-words: func(text: string, limit: s64) -> list<word-count>;
}
```

`host.py`는 텍스트 파일을 읽어 이 함수에 넘기고 결과를 출력합니다. 마지막 인자는 출력할 단어 수이며 생략하면 5입니다.

```sh
python -m pip install wasmtime
python host.py target/wasm32-wasip2/word-count.component.wasm sample.txt 3
```

```text
the: 4
sea: 2
sees: 2
```

## 웹 브라우저에서 실행하기

패키지를 WASM으로 빌드한 뒤, 이 폴더에서 웹 서버를 시작합니다.

```sh
avocet build --target wasm32-wasip2 .
python -m http.server 8000 --bind 127.0.0.1
```

<http://127.0.0.1:8000/web/>을 엽니다. 텍스트나 단어 수를 바꾸면 표가 바로 바뀌고, **main 실행** 버튼을 누르면 `main`의 출력 세 줄이 나타납니다. 서버는 `Ctrl+C`로 끝냅니다.

브라우저는 `file://` 페이지에서 모듈을 불러오지 못하므로 `index.html`을 파일로 직접 열 수 없습니다. 페이지가 `../target/`의 모듈을 읽으므로 서버는 `web`이 아니라 `examples/wasm/words`에서 시작해야 합니다.

브라우저는 컴포넌트를 직접 실행하지 못합니다. 그래서 [web/word-count.js](web/word-count.js)가 코어 모듈을 불러와 컴포넌트 호스트의 일을 대신합니다.

1. 모듈이 가져오는 WASI 함수 `fd_write`를 제공해 `println`의 출력을 페이지로 보냅니다.
2. `cabi_realloc`으로 할당한 메모리에 문자열을 UTF-8로 쓰고 `top-words`를 호출합니다. 문자열은 호출받은 쪽이 해제합니다.
3. 결과의 레코드를 메모리에서 읽은 뒤 `cabi_post_…#top-words`를 불러 해제합니다.

`std.fs`, `std.path`, `std.time`을 쓰는 프로그램의 코어 모듈은 컴포넌트에 든 시스템 런타임이 필요하므로 이 방법으로 실행할 수 없습니다.

## 코드를 바꿀 때

- 공개 함수는 스칼라, 문자열, 리스트, 튜플, 레코드, enum, 옵션, `Result`를 주고받을 수 있습니다. `Map`은 함수 안에서만 쓸 수 있어 `top_words`는 리스트를 반환합니다.
- `sort_by`는 아직 WASM으로 빌드되지 않습니다. `top_words`는 가장 많은 단어를 `Map`에서 하나씩 꺼내 순서를 정합니다.
- `top_words`의 매개변수나 반환 타입을 바꾸면 `word-count.wit`에 맞게 `host.py`와 `web/word-count.js`도 고칩니다.

지원 범위는 [타깃 지원표](../../../docs/reference/target-support.md), 내부 구조는 [WASM 설계](../../../docs/design/codegen/wasm.md)에 있습니다.
