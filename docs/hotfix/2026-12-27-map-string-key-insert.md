# Hotfix: 문자열 키 Map의 삽입이 느려짐

상태: `draft` | 담당: `미정` | 작성일: `2026-12-27`

## 문제

### 현재 동작

서로 다른 문자열 키를 넣고 조회하는 `map_str_insert_lookup`이 `v0.1.6`보다 느리다. LLVM Release에서 15회 교대로 쟀고, 변화율은 같은 회차끼리 비교한 값의 중앙값이다.

| 플랫폼 | 5만 건 | 50만 건 | 50만 건에서 느린 회차 |
| --- | ---: | ---: | ---: |
| Linux x86-64 | +3.9% | +8.8% | 15/15 |
| Windows x86-64 | +5.1% | +8.4% | 15/15 |

정수 키(`map_int_insert_lookup`)는 두 플랫폼 모두 ±3% 안이다. 결과값은 같다.

### 기대 동작

공유된 Map의 복사 성능을 유지하면서, 새 문자열 키의 삽입을 `v0.1.6`의 +3% 안으로 되돌린다.

### 재현

```sh
python tests/benchmarks/language_features/compare_releases.py <v0.1.6-release> target/release <clang> <출력> \
  --case map_str_insert_lookup_50000 --case map_str_insert_lookup_500000
```

## 영향과 원인

- 영향받는 사용자·기능·타깃: 문자열 키를 많이 넣는 네이티브 프로그램. WASM은 다른 Map 구현을 쓴다.
- 구간 확인(Linux, 시작 시간을 뺀 중앙값의 변화):

| 비교 | 5만 건 | 50만 건 |
| --- | ---: | ---: |
| `v0.1.6` → `ea7ff65` | −1.4% | −4.7% |
| `ea7ff65` → 현재 | +7.2% | +10.6% |

- 원인 판단: `ea7ff65` 뒤에 문자열 키 저장을 바꾼 커밋은 `0742df1`뿐이다. 이 커밋은 키를 `Box<[u8]>`에서 참조 계수가 있는 `MapStringKey`로 바꿨다. 키마다 객체 헤더, 길이와 NUL을 더 할당하고, 원자적 참조 계수로 승격하고, 해제할 때 참조 계수를 줄인다. `0742df1`만 따로 빌드하거나 단계별 비용을 재지는 않았다.
- 근거: [`values.rs`](../../runtime/avocet-rt/src/values.rs)의 `MapStringKey`, [Map COW trivial 값 복제](2026-12-26-map-cow-trivial-clone.md)
- 명세상 제한인지 구현 결함인지: 구현의 비용이다. 같은 변경이 문자열 키 Map의 공유 복사를 79% 줄였으므로 단순히 되돌리지 않는다.

## 범위

### 포함

- 새 문자열 키의 할당, 승격, 해제 비용

### 제외

- 조회의 해시 비용([Map 조회 오버헤드](2026-12-26-map-lookup-overhead.md))

## 관련 계약과 설계

- 명세: 변경 없음
- 설계 또는 ADR: [범용 Map 값 저장](../design/memory/generic-map-value-storage.md), [성능 목표](../quality/performance-targets.md)
- 기존 회귀 테스트·사례: `values.rs`의 `cow_trivial_tests`, [`collections_map_cow_trivial_e2e.rs`](../../crates/avocet-cli/tests/collections_map_cow_trivial_e2e.rs)

## 수정 계획

1. [ ] `0742df1`만 빌드해 원인 커밋을 확정하고, 삽입·조회·해제를 나눠 프로파일링한다.
2. [ ] 키를 처음부터 원자적 객체로 만들어 승격 단계를 없애거나, 첫 공유 복사 때 승격하는 방법을 비교한다.
3. [ ] 삽입과 공유 복사를 함께 재고 이 계획의 결과를 갱신한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 삽입 성능 | 위 재현 명령, Linux와 Windows | `v0.1.6` 대비 +3% 이내 | 미실행 |
| 공유 복사 성능 | `cow_string_key` 교대 측정 | 현재 대비 +3% 이내 | 미실행 |
| 메모리 안전성 | `tools/verify-map-asan.py` | 오류·누수 0건 | 미실행 |
| 관련 회귀 | `cargo test -p avocet-rt`, `collections_map_*_e2e` | 모두 통과 | 미실행 |

## 위험과 복구

- 회귀 가능성이 있는 영역: 스레드 사이에 공유한 Map의 키 참조 계수, 할당 실패 처리
- 실패 시 복구 또는 변경 되돌리기: 키 표현의 변경만 되돌린다.
- 배포 순서나 호환성 제약(해당 시): 런타임 내부 표현이므로 공개 ABI에는 영향이 없다.

## 결과

등록과 구간 확인만 했다. 수정은 수행하지 않았다.
