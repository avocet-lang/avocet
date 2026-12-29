# 결함 재현 케이스

[hotfix 계획](../../docs/hotfix/README.md) 가운데 2026-12-28에 등록한 결함 60건의 재현 코드다. 이름이 같은 `.json`은 결함을 고친 뒤의 기대 결과다. 아직 고치지 않은 결함은 이 기대와 다르게 동작한다.

- 케이스 하나를 실행한다: `avocet test --offline testset/defects/const_cycle.avo`
- [다형 재귀](../../docs/hotfix/2026-12-28-polymorphic-recursion.md)의 재현 코드는 계획 문서에만 있다. 끝나지 않고 메모리를 초당 600MiB 이상 쓰므로 메모리 한도 없이 실행하지 않는다.
- [테스트 오류 격리](../../docs/hotfix/completed/2026-12-28-test-error-isolation.md)의 재현 코드도 계획 문서에만 있다.
- 결함을 고치면 케이스를 [`language_defect_cases_e2e`](../../crates/avocet-cli/tests/language_defect_cases_e2e.rs)의 목록에 추가한다. 이 테스트가 JIT, Debug, LLVM Release, WASM에서 기대 결과를 확인한다.
- 계획 문서의 `avocet run --offline -- testset/defects`는 케이스를 만든 별도 프로젝트의 실행기를 부르는 명령이다. 이 저장소에는 그 실행기가 없다.
