# RFC-0015 증분 네이티브 선택 검증

- **날짜:** 2026-12-30
- **커밋:** `79576b51`에 RFC-0015 마무리 변경을 더한 작업 트리
- **환경:** Linux 6.8 x86-64, AMD Ryzen Threadripper PRO 5955WX, rustc 1.100.1, ASAN은 nightly 1.103.0

## 결론

증분 검사는 비교한 모든 상태에서 새로 계산한 결과와 같았고, 두 지연 gate를 통과했다. 차등 검증에서 MCP와 LSP가 CLI와 다르게 답하는 결함 다섯 가지를 찾아 고쳤다. 원격 CI에서는 아직 실행하지 않았다.

## 기준

[RFC-0015의 Verification](../../rfcs/0015-incremental-mcp-native-selection.md#verification), [성능 기준](../../quality/performance-targets.md)

## 찾아서 고친 결함

수정 전 MCP와 LSP는 모듈을 하나씩 따로 하강했다. 그래서 CLI의 프로젝트 빌드가 모듈 사이에 전달하는 정보가 빠졌다.

| 입력 | 수정 전 MCP·LSP | CLI와 수정 후 |
| --- | --- | --- |
| 다른 모듈의 제네릭 함수나 메서드 호출 | 올바른 프로그램에 `E4017` | 통과 |
| 매개변수를 소유하는 다른 모듈의 메서드 호출 | 올바른 프로그램에 `E4017` | 통과 |
| 넘긴 타입 때문에 다른 모듈의 제네릭 본문에서 생기는 오류 | 호출한 쪽의 `E4017` | 제네릭 본문의 `E4001`, `E4017`, `E4031` |
| 경고와 네이티브 미지원 본문이 함께 있는 파일 | 경고만 보고 | 둘 다 보고 |
| 경고가 있는 파일의 테스트 실행 | 실행하지 않음 | 실행 |

## 결과

| RFC 항목 | 확인한 내용 | 결과 |
| --- | --- | --- |
| 1. 차등 비교 | 다섯 모듈을 시드 4개로 150번씩 편집하고, 모든 버전 40개를 적용했다가 되돌렸다. 편집마다 모든 모듈의 진단·패치를 새 DB 및 전체 계산과, 네이티브 export를 전체 계산과 비교했다. | 차이 없음 |
| 2. 전파 방향 | 25모듈 연쇄에서 `mod_24`나 `mod_00`의 본문을 고치면 질의마다 모듈 하나만 다시 계산한다. `mod_12`가 네이티브로 지원되지 않게 되면 `mod_12`–`mod_24`의 13개만 다시 선택하고 하강은 하나만 한다. | 통과 |
| 3. 그래프 변경 | 다이아몬드, 모듈 추가·삭제, import 변경, 두 파일·세 파일·자기 순환을 새 서버와 비교했다. | 차이 없음 |
| 4. 식별자와 도구 일치 | 같은 이름의 타입·메서드·함수, import 순서, 위치 이동, 오류가 있는 의존 모듈, include 경로 변경을 검사했다. MCP·LSP·CLI는 단일 디렉터리와 패키지에서 같은 진단을 냈고, MCP와 CLI는 패치도 같았다. | 통과 |
| 5. 지연 | 아래 표 | 통과 |
| 6. 회귀와 메모리 | 전체 테스트 1,891개 중 1,890개 통과, 엄격 할당 감사 143개 통과, ASAN·LSAN 433개 통과 | 이번 변경에 의한 실패 0 |

전체 테스트에서 실패한 것은 `cancelled_task_pre_poll_and_post_defer_state_transitions`다. 이미 등록된 [비동기 취소 테스트의 간헐 실패](../../hotfix/2026-12-26-async-cancellation-test-flakiness.md)이며 이번 변경 때문이 아니다. 같은 프로그램을 32개 병렬로 640번씩 번갈아 실행하면 `79576b51`에서 29번, 이번 변경에서 20번 실패했고, 모두 기록된 것과 같은 `resumed,cleaned,after_post`였다.

테스트가 결함을 잡는지 보려고 소스 사본에 결함 7개를 하나씩 넣었다. 6개는 테스트가 실패했다. 나머지 하나는 인터페이스 변경을 importer에 알리지 않는 결함이었다. 같은 변경이 importer의 MIR이나 native export로도 전달되므로 결과가 달라지지 않았다.

### 지연

"수정 전"은 `79576b51`이다. 증분 선택은 이 커밋에 이미 들어 있으므로, 아래 표는 증분 선택의 효과가 아니라 이번 결함 수정의 영향을 보여 준다. 증분 선택을 도입하기 전의 Release 중앙값은 [54.5 ms](0.1.3-w7-release-candidate.md#10k-증분-편집-병목-측정)였다. 장비와 픽스처가 달라 아래 값과 배율을 계산할 수는 없다.

10k gate는 10,222줄·25모듈에서 `mod_24`를 5번 고친 중앙값이다. 수정 전후 실행 파일을 번갈아 Release 10회, Debug 5회 실행했다.

| 항목 | 기준 | 수정 전 | 수정 후 | 수정 후 전체 표본 범위 |
| --- | --- | --- | --- | --- |
| 10k `avocet_check`, Release | 10 ms | 1.48 ms | 1.51 ms | 1.47–2.41 ms |
| 10k `avocet_check`, Debug | 100 ms | 7.54 ms | 8.12 ms | 7.85–9.97 ms |
| self-healing 30개 평균, Release | 10 ms | 0.20 ms | 0.21 ms | 한 실행에서 최대 1.05 ms |
| self-healing 30개 평균, Debug | 10 ms | 1.32 ms | 1.43 ms | 한 실행에서 최대 9.10 ms |

gate는 고친 `mod_24`를 짧은 파일로 바꾼다. 원래 크기를 유지한 비슷한 프로젝트에서 6회 실행한 중앙값은 다음과 같다. 기준이 없는 참고 값이다(Release).

| 편집 | 수정 전 | 수정 후 |
| --- | --- | --- |
| 25개 파일의 첫 검사 | 235 ms | 184 ms |
| `mod_24` 본문 | 7.5 ms | 7.1 ms |
| `mod_00` 본문, 두 파일 검사 | 7.2 ms | 5.5 ms |
| 제네릭 함수가 있는 프로젝트의 첫 검사 | 635 ms (잘못된 `E4017`) | 440 ms |
| 제네릭 함수가 있는 프로젝트의 `mod_24` 본문 | 24 ms (잘못된 `E4017`) | 19 ms |

제네릭 본문이 있으면 편집마다 프로젝트 전체를 다시 선택하므로 10 ms를 넘는다. RFC의 gate는 제네릭이 없는 픽스처에 적용된다.

## 재현 방법

```text
cargo nextest run --workspace --no-fail-fast
cargo test -p avocet-mcp --lib db::
cargo test -p avocet-cli --test cli_mcp_lsp_check_parity_e2e
AVOCET_STRICT_ALLOC_AUDIT=1 cargo nextest run -p avocet-mcp -p avocet-lsp -p avocet-codegen-cranelift
python tools/run-local-tests.py asan
cargo test --release -p avocet-mcp --test mcp_symbol_and_slice_tests -- --ignored --nocapture
cargo test --release -p avocet-mcp --test ai_self_healing_bench_30 -- --ignored --nocapture
```

## 미확인 항목

- 원격 CI에서는 실행하지 않았다.
- Windows에서는 이번 변경을 실행하지 않았고 지연도 재지 않았다.
- macOS는 로컬 환경이 없어 확인하지 못했다. 이 상태로 완료 처리하고, macOS에서 문제가 나오면 [핫픽스](../../hotfix/README.md)로 처리하기로 했다(2026-12-30).
