# 표준 라이브러리 API 계약 검증 범위

공개 API마다 계약을 확인하는 테스트가 있는지 센 결과다. [`stdlib_api_coverage_e2e.rs`](../../crates/avocet-cli/tests/stdlib_api_coverage_e2e.rs)가 [증거 목록](../../tests/stdlib-api-coverage.json)에서 만든다. 직접 고치지 않고 다시 만든다. 집계 기준은 [테스트 전략](../quality/testing-strategy.md#표준-라이브러리-api-범위)에 있다.

## 결론

- 공개 API: 227개
- 정상 결과를 확인하는 테스트가 있는 API: 208/227 (91.6%)
- 실패 계약(`Err`, `none`, 트랩)의 검증: 53/106 (50.0%)
- 계약이 모두 검증된 API: 165/227 (72.7%)
- 목록에는 있지만 호출할 수 없는 API: 9개

## 모듈별 결과

각 칸은 `테스트가 있는 계약 수/전체 계약 수`다. 해당 계약이 없으면 `–`로 적는다.

| 모듈·타입 | API | 정상 결과 | `Err` | `none` | 트랩 |
| --- | --- | --- | --- | --- | --- |
| `Range` | 1 | 1/1 | – | – | 1/1 |
| `[T]` | 29 | 29/29 | – | 7/9 | 1/1 |
| `number` | 7 | 7/7 | – | – | 1/1 |
| `print, println` | 2 | 2/2 | – | – | – |
| `std.arena` | 14 | 12/14 | – | 2/3 | 3/3 |
| `std.db` | 10 | 9/10 | 2/9 | – | – |
| `std.env` | 2 | 2/2 | – | 1/1 | – |
| `std.fs` | 24 | 22/24 | 5/20 | – | – |
| `std.http` | 19 | 16/19 | 7/15 | – | – |
| `std.io` | 4 | 4/4 | 1/1 | 1/1 | – |
| `std.json` | 7 | 7/7 | 1/1 | – | 1/1 |
| `std.math` | 1 | 1/1 | – | – | – |
| `std.mime` | 1 | 1/1 | – | 1/1 | – |
| `std.net` | 8 | 8/8 | 0/8 | – | – |
| `std.par` | 10 | 3/10 | – | – | 1/5 |
| `std.path` | 11 | 10/11 | – | 2/4 | – |
| `std.process` | 6 | 6/6 | 1/1 | – | – |
| `std.task` | 6 | 6/6 | 1/1 | – | – |
| `std.tensor` | 11 | 8/11 | 2/8 | – | – |
| `std.time` | 20 | 20/20 | – | – | 1/1 |
| `std.url` | 7 | 7/7 | 1/1 | 4/4 | – |
| `str` | 22 | 22/22 | – | 3/3 | – |
| `{K: V}` | 5 | 5/5 | – | 2/2 | – |
| **합계** | 227 | 208/227 | 21/65 | 23/28 | 9/13 |

## 테스트가 없는 계약

### 정상 결과: 19개

- `std.arena`: `ArenaSlot.generation`, `ArenaSlot.value`
- `std.db`: `Transaction.query`
- `std.fs`: `current_dir`, `remove_dir`
- `std.http`: `get_text`, `request`, `respond_with_content_type`
- `std.par`: `dot_f32`, `dot_f64`, `scale_add`, `scale_add_f64`, `sum_f32`, `sum_f64`, `sum_i64`
- `std.path`: `to_native`
- `std.tensor`: `Tensor.device_id`, `Tensor.to_cpu`, `Tensor.to_cuda`

### `Err`: 44개

- `std.db`: `Connection.begin`, `Connection.query`, `Pool.acquire`, `Transaction.query`, `Transaction.rollback`, `postgres`, `sqlite`
- `std.fs`: `append_text`, `copy`, `create_dir`, `current_dir`, `file_size`, `list_dir`, `modified_ms`, `read_lines`, `read_text_async`, `remove_dir_all`, `remove_file`, `rename`, `write_bytes`, `write_text`, `write_text_async`
- `std.http`: `accept`, `address`, `get_json`, `headers`, `listen`, `listen_tls`, `request_bytes_with_options`, `respond_with_content_type`
- `std.net`: `accept`, `address`, `connect`, `connect_tls`, `listen`, `listen_tls`, `read`, `write`
- `std.tensor`: `Tensor.add`, `Tensor.to_cpu`, `Tensor.to_cuda`, `Tensor.to_dlpack`, `Tensor.to_list`, `from_dlpack`

### `none`: 5개

- `[T]`: `last`, `min`
- `std.arena`: `ArenaSlot.value`
- `std.path`: `file_name`, `stem`

### 트랩: 4개

- `std.par`: `dot_f32`, `dot_f64`, `scale_add`, `scale_add_f64`

## 호출할 수 없는 API

`avocet doc --stdlib`에 나오지만 사용하면 `E4002`가 난다. 위의 수치에는 테스트가 없는 API로 포함했다.

`std.arena.ArenaSlot.generation`, `std.arena.ArenaSlot.value`, `std.par.dot_f32`, `std.par.dot_f64`, `std.par.scale_add`, `std.par.scale_add_f64`, `std.par.sum_f32`, `std.par.sum_f64`, `std.par.sum_i64`

## 생성 문서에 이름이 없는 API

동작하는 내장 API 55개의 이름이 `avocet doc --stdlib`에 나오지 않는다. 다른 타입에 같은 이름이 있으면 세지 않으므로 실제로는 더 많을 수 있다.

`Range.enumerate`, `[T].all`, `[T].any`, `[T].clear`, `[T].concat`, `[T].contains`, `[T].count`, `[T].enumerate`, `[T].filter`, `[T].find`, `[T].first`, `[T].fold`, `[T].get`, `[T].index_of`, `[T].insert`, `[T].is_empty`, `[T].join`, `[T].last`, `[T].map`, `[T].pop`, `[T].remove`, `[T].reversed`, `[T].slice`, `[T].sort_by`, `[T].sorted`, `[T].sum`, `print`, `println`, `std.task.TaskScope.cancel`, `std.task.TaskScope.spawn`, `std.task.is_cancelled`, `std.task.sleep_ms`, `std.task.timeout`, `str.chars`, `str.compare`, `str.contains`, `str.ends_with`, `str.find`, `str.is_empty`, `str.lines`, `str.pad_left`, `str.pad_right`, `str.repeat`, `str.replace`, `str.slice`, `str.starts_with`, `str.to_lower`, `str.to_upper`, `str.trim_end`, `str.trim_start`, `{K: V}.contains`, `{K: V}.enumerate`, `{K: V}.get`, `{K: V}.keys`, `{K: V}.remove`

## 조건부 증거

다음 테스트는 외부 환경이 있을 때만 실행된다. 위의 수치에는 검증된 계약으로 포함했다.

- [`tests/db/postgres.avo`](../../tests/db/postgres.avo), PostgreSQL: `std.db.Transaction.commit`(`Err`), `std.db.postgres`(정상 결과)
- [`tests/tensor/torch.avo`](../../tests/tensor/torch.avo), PyTorch: `std.tensor.Tensor.device_type`(정상 결과), `std.tensor.Tensor.to_dlpack`(정상 결과), `std.tensor.from_dlpack`(정상 결과)
