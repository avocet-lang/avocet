# WASM 예제: 태양계 시뮬레이션

Avocet으로 계산한 태양계와 같은 연산을 수행하는 JavaScript 엔진을 브라우저에서 나란히 실행합니다. [src/main.avo](src/main.avo)를 WebAssembly로 빌드하고 [web/](web/index.html)의 화면에서 두 엔진의 상태와 실행 시간을 비교합니다.

## 준비

- Rust와 Cargo, 또는 이 예제를 지원하는 `avocet` 실행 파일. 소스는 부동소수점 `sqrt()`를 사용하므로 이 기능을 포함한 컴파일러가 필요합니다.
- Python 3. 웹 서버 실행에 사용하며 추가 패키지는 필요하지 않습니다.
- WebAssembly, 모듈 Worker, `OffscreenCanvas`, Worker의 `requestAnimationFrame`, WebGL 2를 지원하는 브라우저.

저장소에서 컴파일러를 빌드하려면 저장소 루트에서 다음을 실행합니다.

```sh
cargo build --locked -p avocet-cli
export PATH="$PWD/target/debug:$PATH"
```

Windows PowerShell에서는 두 번째 명령 대신 `$env:Path = "$(Get-Location)\target\debug;$env:Path"`를 사용합니다. 이후 명령은 모두 **`examples/wasm/solar` 폴더**에서 실행합니다.

```sh
cd examples/wasm/solar
```

## WASM 빌드

```sh
avocet check --target wasm32-wasip2 .
avocet build --release --target wasm32-wasip2 .
```

`check`는 타깃에서 지원하지 않는 기능을 빌드 전에 확인합니다. `build`가 만드는 파일은 다음과 같습니다.

| 파일 | 용도 |
| --- | --- |
| `target/wasm32-wasip2/solar.wasm` | 브라우저에서 읽는 코어 WebAssembly 모듈 |
| `target/wasm32-wasip2/solar.component.wasm` | WASI 컴포넌트 |
| `target/wasm32-wasip2/solar.wit` | 컴포넌트의 공개 인터페이스 정의 |

이 명령의 `--release`는 웹 페이지의 빌드 안내와 맞춘 옵션입니다. 현재 WASM 타깃은 자체 인코더로 빌드하므로 이 옵션이 네이티브 LLVM Release 빌드를 선택하거나 별도의 WASM 최적화를 보장하지는 않습니다. WASM 빌드에 LLVM이나 C 링커는 필요하지 않습니다.

원한다면 같은 폴더에서 네이티브 인라인 테스트도 실행할 수 있습니다. 정상적으로 끝나면 4개 테스트가 통과합니다.

```sh
avocet test .
```

## 브라우저에서 실행

빌드한 뒤 같은 폴더에서 서버를 시작합니다.

```sh
python3 serve.py
```

Windows에서는 `py serve.py`를 사용할 수 있습니다. 브라우저에서 <http://localhost:8000/web/>을 열고 **시작**을 누릅니다. 천체 수, 배속과 화면 배율을 바꾸거나 **물리 전용 벤치마크**를 실행할 수 있습니다. 비교 결과와 통계는 페이지에 표시되고 JSON이나 CSV로 내려받을 수 있습니다. 서버는 `Ctrl+C`로 종료합니다.

다른 포트를 사용하려면 `python3 serve.py 8080`처럼 지정하고 <http://localhost:8080/web/>을 엽니다. [serve.py](serve.py)는 `127.0.0.1`에서 이 예제 폴더를 제공하며, WASM MIME 타입과 `Cross-Origin-Opener-Policy`·`Cross-Origin-Embedder-Policy` 헤더를 설정합니다. 격리 헤더는 브라우저의 시간 측정 해상도를 높이는 데 사용됩니다.

`web/index.html`을 파일로 직접 열지 말고 HTTP 서버로 접근하세요. 페이지는 `../target/wasm32-wasip2/solar.wasm`을 요청하므로 서버가 `web` 폴더만이 아니라 **이 예제 폴더**를 제공해야 합니다. `solar.wasm이 없습니다`가 표시되면 위 빌드 명령을 이 폴더에서 실행했는지 확인하세요.

## 시뮬레이션 모델

- 태양, 행성 8개와 소행성을 계산합니다. 기본값인 100,000개에서는 소행성이 99,991개입니다.
- 태양과 행성은 서로 끌어당깁니다. 소행성은 이 9개 천체의 중력만 받으므로 한 스텝의 계산량은 천체 수에 비례합니다.
- 행성은 JPL의 J2000 궤도 요소와 질량에서 시작합니다. 소행성은 고정된 시드로 만들며 8개 중 7개는 소행성대, 1개는 카이퍼대에 둡니다.
- 적분은 Leapfrog(이동-가속-이동), 시간 간격은 0.5일, 계산은 모두 `f64`입니다. 단위는 AU, 일, 태양 질량입니다.
- 초기 상태는 Avocet이 한 번 만들고 JavaScript 엔진이 그 비트를 복사합니다. 이후에는 각자 계산합니다.

두 엔진은 같은 연산을 같은 순서로 하므로 결과가 비트 단위로 같아야 합니다. 일시 정지하면 두 상태의 모든 비트로 만든 해시를 비교해 오른쪽 위에 표시합니다.

천체의 크기는 보기 쉽게 키운 것이며 실제 비율이 아닙니다. **압축** 보기는 거리 r을 √r로 그립니다. 두 변환은 [web/renderer.js](web/renderer.js)의 셰이더에만 있고 물리 계산에는 영향을 주지 않습니다.

## 성능 측정

화면의 통계는 엔진의 `step` 호출 시간만 잽니다. 렌더링과 렌더링용 좌표 변환은 들어가지 않습니다. 두 엔진은 각자의 Worker에서 동시에 실행되어 CPU 캐시와 메모리 대역폭을 나눠 쓰고, 화면의 시계는 느린 엔진에 맞춥니다. 따라서 엔진을 비교할 때는 **물리 전용 벤치마크**의 값을 쓰세요.

벤치마크는 다음 순서로 실행합니다.

1. 화면을 그리지 않고 새 초기 상태에서 시작합니다.
2. 브라우저가 최적화 컴파일을 마치도록 두 엔진을 같은 스텝만큼 미리 실행합니다.
3. 한 번에 한 엔진씩 10라운드를 실행합니다. 먼저 실행하는 엔진은 라운드마다 바뀝니다.
4. 두 상태의 해시를 비교합니다. 다르면 결과를 비교에 쓸 수 없다고 표시합니다.

다음은 Linux(WSL2, 논리 코어 8개)의 헤드리스 Chromium 145에서 천체 100,000개로 잰 예입니다. 값은 컴퓨터와 브라우저에 따라 달라집니다.

| 항목 | Avocet WASM | JavaScript | 비율 |
| --- | ---: | ---: | ---: |
| 평균 (ms/스텝) | 6.03 | 3.50 | 1.72× |
| P95 (ms/스텝) | 6.37 | 3.85 | 1.65× |
| P99 (ms/스텝) | 7.18 | 4.21 | 1.71× |
| 렌더링 좌표 변환 (ms) | 2.58 | 0.32 | 8.01× |
| 엔진 메모리 전체 (MiB) | 12.9 | 5.7 | |

현재는 Avocet WASM이 느립니다. Avocet은 리스트 원소에 접근할 때마다 리스트 머리를 다시 읽고 범위와 공유 여부를 검사하며, WASM 백엔드는 이런 검사를 반복문 밖으로 옮기지 않습니다. 여러 블록으로 된 함수를 `br_table` 분기로 만드는 방식도 비용을 더합니다.

측정값을 읽을 때 참고할 점은 다음과 같습니다.

- **메모리:** WASM 선형 메모리는 줄어들지 않으므로 천체 수를 줄여도 전체 값은 그대로입니다. JavaScript 쪽은 TypedArray의 크기만 더한 값이며 엔진의 나머지 힙은 포함하지 않습니다.
- **반복문 전개:** 두 엔진 모두 소행성 한 개에 대한 9개 천체의 계산을 풀어 썼습니다. 안쪽 반복문보다 두 엔진 모두 빠릅니다.
- **타이머:** `serve.py`가 아닌 서버를 쓰면 브라우저의 시간 해상도가 낮아집니다. 벤치마크는 이를 줄이려고 표본 하나가 2ms 이상 걸리도록 스텝을 묶습니다.

## 구성

- [Avocet.toml](Avocet.toml): 패키지 이름과 버전.
- [src/main.avo](src/main.avo): 초기 상태, 물리 계산, 측정 및 인라인 테스트.
- [web/wasm-engine.js](web/wasm-engine.js): 코어 모듈의 함수를 호출하고 선형 메모리에서 상태를 읽는 어댑터.
- [web/js-engine.js](web/js-engine.js): 비교용 JavaScript 물리 엔진.
- [web/worker.js](web/worker.js): 각 엔진의 계산과 렌더링을 별도 Worker에서 실행.
- [web/renderer.js](web/renderer.js): 두 엔진이 함께 쓰는 WebGL 2 렌더러.
- [web/main.js](web/main.js): 제어, 공통 시계와 카메라, 벤치마크, 다운로드.

웹 어댑터는 컴포넌트가 아닌 **코어 모듈**의 내보내기와 내부 메모리 배치에 의존합니다. `World` 필드나 공개 함수 시그니처를 바꾸면 어댑터를 함께 확인하고 WASM을 다시 빌드하세요. 타깃의 일반적인 지원 범위는 [타깃 지원표](../../../docs/reference/target-support.md)를 참고하세요.
