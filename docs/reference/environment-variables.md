# 환경 변수

## 빌드

| 변수 | 동작 |
| --- | --- |
| `AVOCET_RT_DIR` | 링크할 런타임 라이브러리의 디렉터리. 지정하지 않으면 CLI 옆과 빌드 폴더에서 찾는다. |
| `AVOCET_AR` | 라이브러리 패키지의 정적 아카이브(`.lib`/`.a`) 생성에 쓸 아카이버 경로. 지정하지 않으면 Windows는 `lib.exe`·`llvm-lib`·`llvm-ar`, Unix는 `ar`·`llvm-ar`를 찾는다. |
| `AVOCET_CC` | Unix에서 링크와 [`[[native.build]]`](../spec/package-manifest.ko.md#6-nativebuild)의 C 컴파일에 쓸 C 컴파일러. 기본값은 `cc`이며, 이 변수가 없고 Linux에 `ld.lld`가 있으면 `cc -fuse-ld=lld`로 프로그램을 링크한다. |
| `AVOCET_LINKER` | Windows에서 프로그램을 링크할 링커. `lld`는 LLVM의 `lld-link`, `msvc`는 `link.exe`다. 지정하지 않으면 `lld-link`를 `PATH`, `AVOCET_LLVM_CLANG`의 폴더, LLVM의 기본 설치 폴더에서 찾고, 없으면 `link.exe`를 쓴다. |
| `AVOCET_CXX` | Linux에서 [`[[native.build]]`](../spec/package-manifest.ko.md#6-nativebuild)의 C++ 컴파일과 C++ 라이브러리의 링크에 쓸 컴파일러. 기본값은 `c++`다. |
| `AVOCET_LLVM_CLANG` | Release에 쓸 `clang`의 경로 |
| `AVOCET_LLC`, `AVOCET_PTXAS` | GPU 커널용 `llc`와 `ptxas`의 경로 |
| `AVOCET_C_INCLUDE_PATH` | C 헤더 검색 경로 |
| `AVOCET_PY_STUB_PATH` | Python 스텁(`.pyi`) 검색 경로 |

## 실행

| 변수 | 동작 |
| --- | --- |
| `AVOCET_BACKEND` | 사용할 디바이스: `cpu`, `cuda`, `metal`, `vulkan` |
| `AVOCET_HAL_TRACE=1` | GPU 전송과 디스패치를 표준 오류에 JSON 줄로 기록 |
| `AVOCET_VULKAN_ALLOW_SOFTWARE=1` | lavapipe 같은 소프트웨어 Vulkan 장치를 허용 |
| `AVOCET_PYTHON` | 사용할 Python 인터프리터. 스텁 검색에도 쓴다. |
| `AVOCET_PYTHON_LIB` | 로드할 `libpython`의 경로 |
| `AVOCET_SQLITE_LIB`, `AVOCET_POSTGRES_LIB` | DB 클라이언트 라이브러리의 경로 |
| `AVOCET_STRICT_ALLOC_AUDIT=1` | 종료할 때 회수하지 못한 런타임 객체를 오류로 처리 |

## 테스트

| 변수 | 동작 |
| --- | --- |
| `AVOCET_REQUIRE_E2E=1` | 외부 도구가 필요한 종단 간 테스트를 건너뛰면 실패 |
| `AVOCET_REQUIRE_WASMTIME=1`, `AVOCET_REQUIRE_CROSS_EXECUTION=1` | Wasmtime, 교차 타깃 실행을 필수로 지정 |
| `AVOCET_WASM_HEAP_STATS=1` | WASM 빌드에 힙 계측을 넣는다. `main`이 끝나면 할당·해제·재사용 횟수, live·peak 바이트, 페이지 수를 이 순서로 표준 오류에 한 줄씩 쓰고, 해제한 메모리를 `0xDD`로 덮어쓴다. 컴파일할 때 지정한다. |
| `AVOCET_TEST_REQUIRE_LLVM`, `AVOCET_TEST_REQUIRE_NATIVE`, `AVOCET_TEST_REQUIRE_CALLBACK` | LLVM, C 라이브러리, 콜백 테스트를 필수로 지정 |
| `AVOCET_TEST_REQUIRE_SSHD` | Linux에서 `sshd`로 하는 SSH host key 테스트를 필수로 지정 |
| `AVOCET_TEST_REQUIRE_PYTHON`, `AVOCET_TEST_REQUIRE_PYTHON_FREETHREADED` | Python, 프리 스레드 Python 테스트를 필수로 지정 |
| `AVOCET_UPDATE_STDLIB_COVERAGE` | 설정하면 `stdlib_api_coverage_e2e`가 [집계 결과](../reports/stdlib-api-coverage.md)를 비교하지 않고 다시 쓴다. |
| `AVOCET_TEST_GPU` | GPU 테스트 실행 |
| `AVOCET_TEST_POSTGRES_URL` | PostgreSQL 통합 테스트의 접속 주소 |
| `AVOCET_TEST_SQLITE_INCLUDE`, `AVOCET_TEST_SQLITE_LIB` | SQLite 헤더와 라이브러리의 위치 |
| `AVOCET_TEST_SANITIZER` | 테스트 프로그램에 링크할 새니타이저 |
