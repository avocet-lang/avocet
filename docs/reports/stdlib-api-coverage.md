# 표준 라이브러리 API 계약 검증 범위

공개 API마다 계약을 확인하는 테스트가 있는지 센 결과다. [`stdlib_api_coverage_e2e.rs`](../../crates/avocet-cli/tests/stdlib_api_coverage_e2e.rs)가 [증거 목록](../../tests/stdlib-api-coverage.json)에서 만든다. 직접 고치지 않고 다시 만든다. 집계 기준은 [테스트 전략](../quality/testing-strategy.md#표준-라이브러리-api-범위)에 있다.

## 결론

- 공개 API: 227개
- 정상 결과를 확인하는 테스트가 있는 API: 215/227 (94.7%)
- 실패 계약(`Err`, `none`, 트랩)의 검증: 57/105 (54.3%)
- 계약이 모두 검증된 API: 172/227 (75.8%)

## 모듈별 결과

각 칸은 `테스트가 있는 계약 수/전체 계약 수`다. 해당 계약이 없으면 `–`로 적는다.

| 모듈·타입 | API | 정상 결과 | `Err` | `none` | 트랩 |
| --- | --- | --- | --- | --- | --- |
| `Range` | 1 | 1/1 | – | – | 1/1 |
| `TaskScope` | 2 | 2/2 | – | – | – |
| `[T]` | 29 | 29/29 | – | 7/9 | 1/1 |
| `number` | 7 | 7/7 | – | – | 1/1 |
| `print, println` | 2 | 2/2 | – | – | – |
| `std.arena` | 12 | 12/12 | – | 2/2 | 3/3 |
| `std.db` | 10 | 9/10 | 2/9 | – | – |
| `std.env` | 2 | 2/2 | – | 1/1 | – |
| `std.fs` | 24 | 22/24 | 5/20 | – | – |
| `std.http` | 19 | 16/19 | 7/15 | – | – |
| `std.io` | 6 | 4/6 | 1/1 | 1/1 | – |
| `std.json` | 7 | 7/7 | 1/1 | – | 1/1 |
| `std.math` | 1 | 1/1 | – | – | – |
| `std.mime` | 1 | 1/1 | – | 1/1 | – |
| `std.net` | 8 | 8/8 | 0/8 | – | – |
| `std.par` | 10 | 10/10 | – | – | 5/5 |
| `std.path` | 11 | 10/11 | – | 2/4 | – |
| `std.process` | 6 | 6/6 | 1/1 | – | – |
| `std.tensor` | 11 | 8/11 | 2/8 | – | – |
| `std.time` | 20 | 20/20 | – | – | 1/1 |
| `std.url` | 7 | 7/7 | 1/1 | 4/4 | – |
| `str` | 22 | 22/22 | – | 3/3 | – |
| `task` | 4 | 4/4 | 1/1 | – | – |
| `{K: V}` | 5 | 5/5 | – | 2/2 | – |
| **합계** | 227 | 215/227 | 21/65 | 23/27 | 13/13 |

## 테스트가 없는 계약

### 정상 결과: 12개

- `std.db`: `Transaction.query`
- `std.fs`: `current_dir`, `remove_dir`
- `std.http`: `get_text`, `request`, `respond_with_content_type`
- `std.io`: `print`, `println`
- `std.path`: `to_native`
- `std.tensor`: `Tensor.device_id`, `Tensor.to_cpu`, `Tensor.to_cuda`

### `Err`: 44개

- `std.db`: `Connection.begin`, `Connection.query`, `Pool.acquire`, `Transaction.query`, `Transaction.rollback`, `postgres`, `sqlite`
- `std.fs`: `append_text`, `copy`, `create_dir`, `current_dir`, `file_size`, `list_dir`, `modified_ms`, `read_lines`, `read_text_async`, `remove_dir_all`, `remove_file`, `rename`, `write_bytes`, `write_text`, `write_text_async`
- `std.http`: `accept`, `address`, `get_json`, `headers`, `listen`, `listen_tls`, `request_bytes_with_options`, `respond_with_content_type`
- `std.net`: `accept`, `address`, `connect`, `connect_tls`, `listen`, `listen_tls`, `read`, `write`
- `std.tensor`: `Tensor.add`, `Tensor.to_cpu`, `Tensor.to_cuda`, `Tensor.to_dlpack`, `Tensor.to_list`, `from_dlpack`

### `none`: 4개

- `[T]`: `last`, `min`
- `std.path`: `file_name`, `stem`

### 트랩: 0개

없음

## 생성 문서에 이름이 없는 API

동작하는 내장 API 0개의 이름이 `avocet doc --stdlib`에 나오지 않는다.

## 조건부 증거

다음 테스트는 외부 환경이 있을 때만 실행된다. 위의 수치에는 검증된 계약으로 포함했다.

- [`tests/db/postgres.avo`](../../tests/db/postgres.avo), PostgreSQL: `std.db.Transaction.commit`(`Err`), `std.db.postgres`(정상 결과)
- [`tests/tensor/torch.avo`](../../tests/tensor/torch.avo), PyTorch: `std.tensor.Tensor.device_type`(정상 결과), `std.tensor.Tensor.to_dlpack`(정상 결과), `std.tensor.from_dlpack`(정상 결과)
