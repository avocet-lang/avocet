# RFC-0026 2단계 Windows 배포 패키지 스모크

- **날짜:** 2027-01-02
- **커밋:** `f58e0d86c0b3efa712c169d9a52c5ad3fede019d` 위의 작업 트리. 검증 스크립트의 패키지 스모크 변경을 포함한다.
- **환경:** Windows x86-64, Rust/Cargo 1.101.0, clang 23.1.7. 컴파일러와 런타임은 격리된 `CARGO_TARGET_DIR`에 빌드했다.

## 결론

Windows 배포 아카이브를 저장소 밖에 푼 뒤 `std.par.sum_i64`를 호출하는 단일 파일과 작업 공간의 `check`, `test`, `run`, `build`와 빌드 결과 실행이 통과했다. 각 테스트는 `1 passed; 0 failed`, 실행 결과는 `6`이었다. 이 결과는 RFC-0026 2단계 전체의 완료를 뜻하지 않는다.

## 기준

[RFC-0026의 2단계 검증](../rfcs/0026-avocet-stdlib-and-builtin-bindings.md#verification)에서 배포 패키지만으로 단일 파일과 작업 공간의 명령을 수행하는 항목을 확인한다.

## 결과

| 항목 | 기준 | 결과 | 판정 |
| --- | --- | --- | --- |
| 배포 아카이브 | 저장소 밖에서 압축 해제 | `avocet-v0.1.8-x86_64-pc-windows-msvc.zip`, SHA-256 `bba1de85c212929941348d6f4ec3db00036582180c416ae33bba288d40072924` | 통과 |
| 단일 파일 | `check`, `test`, `run`, `build`와 산출물 실행 | 표준 라이브러리 본문 `sum_i64`의 테스트와 실행 결과 일치 | 통과 |
| 작업 공간 | 같은 네 명령과 산출물 실행 | 같은 입력과 결과로 통과 | 통과 |
| 패키지 일반 스모크 | 기존 패키지 스모크 검사 | `Extracted archive smoke checks passed` | 통과 |

## 재현 방법

저장소 루트에서 다음을 실행한다. `package-release.py`의 `--smoke`가 표준 라이브러리 본문 예제와 기존 패키지 스모크를 검사한다.

```powershell
$env:CARGO_TARGET_DIR = Join-Path (Get-Location) 'target/rfc0026-package-build'
.venv\Scripts\python.exe tools/package-release.py --offline --smoke --output target/rfc0026-package
```

기본 `target/release/avocet.exe`는 접근 거부로 빌드가 실패해 별도의 빌드 디렉터리를 사용했다.

## 미확인 항목

- 다른 운영체제의 배포 아카이브는 검사하지 않았다.
- 표준 라이브러리 본문의 호출 위치 전달, WASM `std.par`, 실제 캐시 무효화, GPU와 전후 성능 비교는 이 검사 범위 밖이다. 나머지 2단계 결과는 [Windows 검증](rfc-0026-stage-2-windows-validation.md)에 있다.
