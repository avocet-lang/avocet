# RFC-0026 표준 라이브러리 본문 캐시와 GPU 기준선 검증

- **날짜:** 2027-01-02
- **커밋:** `f58e0d86c0b3efa712c169d9a52c5ad3fede019d`. 비교 컴파일러는 이 커밋의 `std.par.sum_i64` 초깃값만 `0`에서 `1`로 수정했다.
- **환경:** Windows x86-64, Rust/Cargo 1.101.0, clang 23.1.7, NVIDIA GeForce RTX 3080 Ti, 드라이버 610.88.

## 결론

작업 공간 빌드 캐시와 Cranelift·LLVM 객체 캐시는 본문 변경을 반영했다. RTX 3080 Ti에서 기준 컴파일러가 직접 작성한 커널과 `std.par.scale_add` 본문을 CUDA로 실행했다. **이는 2단계 전후 성능 비교나 RFC 전체 완료가 아니다.**

## 기준

[RFC-0026의 2단계 검증](../rfcs/0026-avocet-stdlib-and-builtin-bindings.md#verification)과 [표준 라이브러리 연결 설계](../design/stdlib/declarations-and-bindings.md)를 따른다.

## 결과

| 항목 | 기준 | 결과 | 판정 |
| --- | --- | --- | --- |
| 소스 격리 | 두 소스 트리의 차이는 본문 한 곳 | `git archive f58e0d86`의 두 복사본을 전수 해시 비교; `stdlib/std/par.avo`만 다름 | 통과 |
| 작업 공간 캐시 | 본문 변경 시 재빌드 | 두 컴파일러의 복사본 크기·수정 시각을 동일하게 한 뒤 동일한 경로로 실행. 동일 컴파일러는 캐시 적중, 변경 컴파일러는 재빌드하여 `6` 대신 `7` 출력 | Debug·Release 통과 |
| Cranelift 객체 캐시 | 변경된 코드 재생성 | 첫 빌드 `0/16`, 변경 후 `15/16` 재사용. 결과 `7` | 통과 |
| LLVM 객체 캐시 | 변경된 모듈 재생성 | 첫 빌드 `0/2`, 변경 후 `1/2` 재사용. `LLVM -O3: clang`, 결과 `7` | 통과 |
| 미사용 모듈 | 본문을 참조하지 않으면 코드 생성에서 제외 | 사용자 모듈 두 개만 쓰는 예제의 Debug·Release 객체 캐시에 사용자 모듈 팩만 존재 | 해당 예제 통과 |
| GPU 선택·결과 | CUDA 장치에서 실제 실행 | `examples/gpu/scale_add.avo`: 세 호출 모두 `backend=cuda`, `outcome=gpu`, 예상 결과. `std.par.scale_add` 본문도 CUDA로 실행해 `12,24` 출력 | 해당 예제 통과 |

기준 아카이브 SHA-256은 `735b521bd18fed249cea4627a97f2f9ef7a6086b20c6a760f20bdd790fc8da17`이다. 기준 컴파일러 SHA-256은 `a77e7f9b0063d6a4d1480c585423d98043cbac9563697c5c50cf29390612632f`, 변경 컴파일러는 `8dc03312080208150cbf866640d8ab65e2f7f6d3f141d3115ecfc685c8c8528d`다.

## 재현 방법

각 소스 트리를 `git archive f58e0d86`로 풀고, 하나의 `stdlib/std/par.avo`에서 `sum_i64`의 `reduce(xs, 0, ...)`을 `reduce(xs, 1, ...)`로 바꾼다. 두 트리를 각각 별도 `CARGO_TARGET_DIR`로 `cargo build --release --offline --locked -p avocet-cli` 빌드한다. 패키지 런타임은 [Windows 배포 스모크](rfc-0026-stage-2-package-smoke-windows.md)의 빌드 결과를 사용했다.

```powershell
.venv\Scripts\python.exe tools/verify-stdlib-body-cache.py `
  --baseline target/rfc0026-baseline-build/release/avocet.exe `
  --modified target/rfc0026-modified-build/release/avocet.exe `
  --runtime target/rfc0026-package-build/package-runtime `
  --work-dir target/rfc0026-cache-case-4
```

`--work-dir`은 아직 존재하지 않는 디렉터리여야 한다. 도구는 명령, 출력, 실행 파일 해시와 메타데이터를 해당 디렉터리의 `results.json`에 남긴다. 파일 크기와 수정 시각을 같게 하기 위해 복사한 실행 파일 끝에 패딩을 붙이며 원본 두 실행 파일은 바꾸지 않는다.

CUDA 직접 커널은 `AVOCET_BACKEND=cuda`, `AVOCET_HAL_TRACE=1`을 설정하고 기준 컴파일러로 `run --strict-gpu examples/gpu/scale_add.avo`를 실행했다. `std.par.scale_add` 예제는 입력 `[1, 2]`, `[10, 20]`, 계수 `2`를 사용했다.

## 미확인 항목과 실패한 시도

- 첫 캐시 실험은 출력 실행 파일을 패키지 루트 안에 두어 두 번째 빌드가 작업 공간 캐시에 적중하지 않았다. 출력은 `Built [debug] ... cranelift-cache=16/16`이었고 스크립트의 `assert 'build cache' in warm.lower()`가 `AssertionError`로 실패했다. 출력 파일을 패키지 밖에 둔 위 재실험에서 `Reused cached [debug] build`를 확인했다.
- 처음 사용하지 않는 모듈을 확인한 단일 모듈 LLVM 예제는 객체 캐시 디렉터리가 없어 `FileNotFoundError`로 검사 스크립트가 실패했다. 사용자 모듈 두 개로 구성한 위 재실험은 실제 LLVM 객체 캐시 팩을 확인했다.
- GPU 측정은 기능과 선택 확인이며 성능 전후 비교가 아니다. WASM `std.par`, 호출 위치 전달, GPU·SIMD 성능과 다른 플랫폼은 검증하지 않았다.
