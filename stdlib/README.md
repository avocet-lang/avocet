# Avocet 표준 라이브러리 (`stdlib`)

Avocet 언어로 작성되는 공식 표준 라이브러리 디렉터리입니다. 모든 모듈은 `.` 경로 구분자(`use std.fs`)를 따르며 예외 대신 `Result<T, E>`와 `T?`를 반환합니다.

`std/*.avo`의 `pub extern fn`, `pub extern struct`, `pub struct`가 함수와 타입의 유일한 정의입니다. 컴파일러가 이 파일을 내장해 타입 검사와 문서에 쓰며, 호출하면 연결된 내장 구현이 실행됩니다. [외부 선언](../docs/spec/avocet-spec.ko.md#외부-함수-선언) · [설계](../docs/design/stdlib/declarations-and-bindings.md)

`std.core`와 `std.collections`은 `use` 없이 호출하는 내장 타입의 메서드입니다. 선언은 컴파일러의 [`builtin_methods`](../crates/avocet-hir/src/builtin_methods)에 있습니다. `avocet doc --stdlib --output target/doc`은 두 선언을 함께 HTML로 만듭니다.

## 함수를 추가하거나 고치기

1. `std/<모듈>.avo`에 문서 주석과 함께 선언을 씁니다.
2. [`bindings.rs`](../crates/avocet-hir/src/stdlib/bindings.rs)에 런타임 심볼과 WASI 지원 여부를 적고, 런타임 함수를 [`core.rs`](../runtime/avocet-rt/src/core.rs)의 `CORE_FNS`와 [`std_abi.rs`](../runtime/avocet-rt/src/std_abi.rs)에 등록합니다.
3. `cargo xtask std check`와 `cargo xtask std verify-bindings`로 선언과 구현을 비교합니다.
4. `cargo xtask std test`로 수정한 선언을 넣은 컴파일러를 따로 빌드해 시험합니다.

`std/*.avo`는 표준 라이브러리의 소스이므로 `avocet check`로 사용자 파일처럼 검사하면 `E4036`이 나옵니다. 편집기(`avocet-lsp`)는 `Avocet.toml` 밖의 `stdlib/std/*.avo`를 표준 라이브러리 선언 모드로 인식해 선언과 계약을 검사합니다. 배포 패키지의 `stdlib/`는 읽기 위한 사본이며 컴파일러가 쓰지 않습니다.

## 핵심 모듈 구성 계획 (`stdlib/std/`)

| 모듈 | 역할 | 관련 RFC / 스펙 |
| :---------------- | :------------------------------------------------------------------------------------------------------------------------------------- | :------------------------------------------------------- |
| `std.math` | 부동소수점 제곱근 `sqrt` (`f32`, `f64`) — 내장 연산 | [수치 계약](../docs/spec/avocet-spec.ko.md#산술-비트-연산-및-수치-메서드) |
| `std.core` | 내장 문자열·숫자 메서드와 보간 서식 지정자 (`trim`, `split`, `parse_int`, `{x:>8.2}`) — `use` 없이 사용, Week 49 구현 | [avocet-spec.md](../docs/spec/avocet-spec.md) |
| `std.collections` | 리스트 메서드 (`map`, `filter`, `sorted`, `sort_by`, `fold`, `join`) — Week 49 구현. 맵의 실행 범위는 압축 명세의 지원 레이아웃과 연산을 따름 | [avocet-spec.md](../docs/spec/avocet-spec.md) |
| `std.fs` | 동기 파일 시스템 I/O (`read_text`, `write_text`, `list_dir`, `remove_dir_all` 등, `Result<T, str>` 반환) — 동기 API는 네이티브·WASI, 비동기 텍스트 I/O는 네이티브 | [avocet-spec.md](../docs/spec/avocet-spec.md) |
| `std.path` | 디스크를 읽지 않는 경로 조작 (`join`, `parent`, `extension`, `normalize`), 모든 OS에서 `/` 구분자 — Week 50 구현 | [avocet-spec.md](../docs/spec/avocet-spec.md) |
| `std.json` | `encode`, `decode<T>`, `Serialize`, `Deserialize`를 제공하는 정적 타입 기반 JSON 코덱 (Week 63, 네이티브 타깃) | [언어 명세](../docs/spec/avocet-spec.ko.md#json-stdjson) |
| `std.net` | TCP·TLS 소켓 연결, 수신, 바이트 I/O (Week 64) | [네트워킹](std/network.md) |
| `std.http` | HTTP/1.1·HTTP/2 클라이언트와 서버, `get_text`, `get_json<T>` (Week 64) | [네트워킹](std/network.md) |
| `task` | `use` 없이 쓰는 구조적 동시성 (`task.scope`, `s.spawn`, `.timeout`) | [avocet-spec.md](../docs/spec/avocet-spec.md) |
| `std.time` | 단조 시계 `Instant`, 부호 있는 나노초 `Duration`, `sleep`, `unix_ms` — 네이티브·WASI | [avocet-spec.md](../docs/spec/avocet-spec.md) |
| `std.url`, `std.mime` | 절대 URL 파싱과 확장자 기반 MIME 조회 — 네이티브·WASI | [압축 명세](../docs/spec/avocet-spec.ko.md#바이너리-파일-url-mime-타입) |
| `std.io` | `read_line`은 네이티브·WASI, stderr 도우미는 네이티브 | [표준 입력](../docs/spec/avocet-spec.ko.md#표준-입력) |
| `std.env`, `std.process` | 프로세스 인자·환경 조회와 서브프로세스 실행 — 네이티브 | [서브프로세스](../docs/spec/avocet-spec.ko.md#서브프로세스) |
| `std.db` | SQLite·PostgreSQL 연결 풀, 트랜잭션, 매개변수 바인딩, 행 삽입 (Week 65) | [데이터베이스](std/db.md) |
| `std.par` | MLIR 데이터 병렬 연산 (`map`, `zip_map`, `reduce` — CPU SIMD / GPU 오프로드) | [RFC-0003](../docs/rfcs/0003-backend-mlir-llvm.md) |
| `std.arena` | 순환 자료구조용 세대 인덱스 아레나 (`Pool<T>`, `Id<T>`) — Week 49 네이티브 런타임 구현, 참조 의미론은 [`arena.avo`](../tests/stdlib_reference/arena.avo) | [RFC-0001](../docs/rfcs/0001-memory-mvs-perceus.md) |
| `std.tensor` | 다차원 텐서, 브로드캐스팅, 행렬곱, CPU·CUDA 저장소, DLPack 교환 (Week 66) | [텐서 API](std/tensor.md) |
| `ffi` / `py` | C FFI (`Ptr<T>`, `View<T>`, `PinGuard<T>`) 및 Python FFI (`as_buffer`, `Shared<T>`, `PyError`) | [RFC-0004](../docs/rfcs/0004-zero-cost-ffi.md) |
