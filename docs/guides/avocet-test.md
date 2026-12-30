# `avocet test` 사용 안내

`avocet test`는 소스에 적은 인라인 `test` 블록을 Cranelift JIT로 컴파일해 바로 실행합니다. 실행 파일을 만들지 않으므로 빌드보다 빠르게 동작을 확인할 수 있습니다. 옵션 목록은 [CLI 레퍼런스](../reference/cli.md)에 있습니다.

## 테스트 작성

테스트는 소스 파일의 최상위에 `test "이름" { ... }`으로 둡니다. 같은 파일의 비공개 함수도 호출할 수 있습니다.

```avocet
fn double(x: i64) -> i64 {
    return x * 2
}

test "double works" {
    assert double(2) == 4
    assert double(-3) == -6
}
```

- `assert <조건>`이 거짓이면 그 테스트는 실패하고 나머지 문장은 실행하지 않습니다.
- 테스트 이름은 결과와 `--filter`에서 쓰입니다. 파일 안에서 구별되게 짓습니다.
- 테스트는 실행 파일에 포함되지 않습니다. `build`와 `run`은 테스트 블록을 빼고 컴파일합니다.

문법과 계약 작성법은 [튜토리얼](tutorials/README.md)과 [언어 명세](../spec/avocet-spec.ko.md)를 봅니다.

## 기본 사용법

```sh
avocet test                           # 현재 위치의 패키지 또는 작업 공간
avocet test math.avo                  # 단일 파일
avocet test checkout                  # 패키지 디렉터리
avocet test -p pricing                # 작업 공간의 한 패키지
avocet test --filter double           # 이름에 "double"이 들어간 테스트만
avocet test --error-format ai-json    # JSON 결과
```

```text
$ avocet test math.avo
test "double works" ... ok (0.00 ms)
test result: ok. 1 passed; 0 failed (jit compile 1.31 ms, total 1.38 ms)
```

## 실행할 테스트 고르기

### 입력

| 입력 | 실행 대상 |
| --- | --- |
| `.avo` 파일 | 그 파일의 테스트. `use`로 가져오는 형제 모듈 파일은 함께 컴파일한다. |
| 인자 없음, 디렉터리, `Avocet.toml`, `--manifest-path` | 해당 작업 공간 |

입력 규칙은 [`avocet check`](avocet-check.md#입력-선택)와 같습니다. 작업 공간 실행은 의존성을 해석하므로 `Avocet.lock`을 갱신할 수 있습니다. [잠금 파일이 바뀌는 시점](avocet-pkg.md#잠금-파일이-바뀌는-시점)

### 작업 공간의 패키지

- 기본값은 **작업 공간 구성원**의 테스트입니다. 의존 패키지의 테스트는 실행하지 않습니다.
- `-p, --package <NAME>`은 그 패키지의 테스트만 실행합니다. 작업 공간이 해석한 패키지라면 의존 패키지도 지정할 수 있습니다. 없는 이름이면 종료 코드 2로 끝납니다.
- 어느 경우든 테스트가 호출하는 다른 패키지의 코드는 함께 컴파일합니다.

작업 공간에서는 테스트 이름 앞에 모듈 이름과 `::`이 붙습니다.

```text
$ avocet test
test "checkout::checkout answer" ... ok (0.00 ms)
test result: ok. 1 passed; 0 failed (jit compile 2.15 ms, total 2.23 ms)
```

### 이름 필터

`--filter <TEXT>`는 이름에 `TEXT`가 들어 있는 테스트만 실행합니다. 대소문자를 구별하고, 작업 공간에서는 `checkout::` 같은 모듈 접두어까지 포함한 이름과 비교합니다. 따라서 `--filter "checkout::"`는 `checkout` 모듈의 테스트만 고릅니다. 일치하는 테스트가 없으면 `0 passed; 0 failed`로 성공합니다. 필터 오타로 테스트를 건너뛰지 않았는지 결과의 개수를 확인합니다.

## 실패 결과 읽기

```text
$ avocet test c.avo
test "contract" ... FAILED (0.00 ms)
test "overflow" ... FAILED (0.00 ms)

error[E3021]: Integer overflow: the value does not fit in 'i64'.
  --> c.avo:9:12
   | return x + 1
   = this value is outside the range of 'i64'
error[E3012]: Precondition 'n >= 0' failed for call to 'half'.
  --> c.avo:13:12
   | assert half(-4) == -2
   = call to 'half' violated 'requires n >= 0'
  --> c.avo:2:5
   = precondition defined here
  help (p1, auto=true): Guard call to 'half' so 'n >= 0' holds
summary: 2 error(s), 0 warning(s), 1 auto-fixable
test result: FAILED. 0 passed; 2 failed (jit compile 1.84 ms, total 1.94 ms)
```

각 테스트의 결과 줄 다음에 실패 원인을 진단 형식으로 모아 보여 줍니다. 테스트가 실패하는 주요 원인은 다음과 같습니다.

| 원인 | 진단 |
| --- | --- |
| `assert` 조건이 거짓 | `E3099` |
| 호출한 함수의 `requires`, `ensures` 위반 | `E3012` 등 계약 진단 |
| 정수 오버플로, 0으로 나누기 같은 런타임 오류 | `E3021`, `E3020` 등 |
| 테스트 블록 안의 컴파일 오류 | 해당 컴파일 진단 |

진단 코드의 뜻은 [진단 코드 레퍼런스](../reference/diagnostics.md)에 있습니다.

### 컴파일 오류의 범위

- 오류가 **테스트 블록 안**에만 있으면 그 테스트만 실패로 처리하고 나머지 테스트는 실행합니다.
- 오류가 테스트 밖의 함수나 타입에 있으면 테스트를 하나도 실행하지 않고 진단만 출력합니다. 이때는 [`avocet check`](avocet-check.md)와 같은 결과입니다.
- 경고는 출력하고 테스트는 실행합니다.

## 표준 출력

사람이 읽는 형식에서는 테스트 중 `println` 같은 출력이 결과 줄 앞에 그대로 나옵니다. `--error-format ai-json`에서는 JSON을 파싱할 수 있도록 프로그램 출력을 표시하지 않습니다.

## AI-JSON 출력

```sh
avocet test --error-format ai-json
```

결과는 [AI-JSON v1.0](../spec/ai-json-v1.0.schema.json) 보고서 하나입니다. 실패한 각 테스트와 컴파일 오류가 `diagnostics`에 들어가고, 모두 통과하면 `status`가 `ok`이고 `diagnostics`는 비어 있습니다. 통과한 테스트의 목록은 포함하지 않으므로, 테스트별 통과·실패와 실행 시간이 필요하면 [`avocet mcp`](avocet-mcp.md)의 `avocet_run_tests`를 씁니다. 필드 설명은 [`avocet check`의 AI-JSON 절](avocet-check.md#ai-json-출력)을 봅니다.

## 종료 코드

| 코드 | 뜻 |
| --- | --- |
| 0 | 실행한 테스트가 모두 통과함(실행한 테스트가 없을 때 포함) |
| 1 | 실패한 테스트가 있음, 또는 테스트 밖의 컴파일 오류로 실행하지 못함 |
| 2 | 파일·매니페스트 오류, 없는 `--package`, C 소스 빌드 실패, JIT 컴파일이나 네이티브 라이브러리 로드 실패 |

## 네이티브 라이브러리를 쓰는 테스트

`use c`로 C 라이브러리를 호출하는 코드도 테스트할 수 있습니다. JIT는 실행 중에 라이브러리를 읽으므로 라이브러리 위치를 알아야 합니다.

- 패키지: 매니페스트의 [`[native]`](../spec/package-manifest.ko.md#5-native)에 `libs`, `lib-dirs`, `runtime-files`를 선언합니다. 의존 패키지의 설정도 자동으로 모입니다. [`[[native.build]]`](avocet-build.md#c-소스-빌드)에 선언한 C 소스는 테스트 전에 자동으로 빌드합니다.
- 단일 파일: `-I <DIR>`, `-l <LIB>`, `-L <DIR>`을 줍니다.

```sh
avocet test db.avo -I third_party/sqlite/include -L third_party/sqlite/lib -l sqlite3
```

라이브러리를 읽지 못하면 종료 코드 2와 함께 사용한 라이브러리와 탐색 디렉터리를 `note:`로 알려 줍니다.

## 활용 예

### 고치고 다시 실행하기

```sh
avocet test --filter parser
# 수정
avocet test --filter parser
avocet test
```

### CI

```sh
avocet check
avocet test
```

`test`도 컴파일 오류를 보고하지만 `check`를 먼저 실행하면 컴파일 문제와 테스트 실패를 나눠서 볼 수 있습니다.

## 함께 보기

- [`avocet check`](avocet-check.md) · [`avocet build`](avocet-build.md)
- [튜토리얼 7장: 계약과 defer](tutorials/07-contracts-and-defer.md)
