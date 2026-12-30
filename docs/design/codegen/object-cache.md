---
title: 영속 객체 캐시
id: DESIGN-CG-007
type: design
status: active
implementation: complete
since: v0.1.4
last-reviewed: 2026-12-26
related: [ADR-0023, DESIGN-CG-001, DESIGN-CG-002, DESIGN-TOOL-005, DESIGN-FE-002]
---

# 영속 객체 캐시

## Overview

작업 공간 빌드는 빌드 사이에 코드 생성 결과를 디스크에 보관하고, 입력이 같은 부분은 다시 컴파일하지 않는다. 백엔드가 둘이므로 캐시도 둘이다.

| 캐시 | 단위 | 위치 |
| --- | --- | --- |
| Cranelift 함수 캐시 | 함수 | `target/<프로필>/cranelift-objects/` |
| LLVM 객체 캐시 | 모듈의 LLVM 객체 | `target/release/llvm-objects/` |

두 캐시는 같은 저장 형식인 팩 파일과 같은 실패 정책을 쓴다. 출력 파일 전체를 재사용하는 [작업 공간 빌드 캐시](../tooling/workspace-build-cache.md)가 빗나간 뒤에 동작한다. 결정의 이유는 [ADR-0023](../../adr/0023-persistent-object-cache.md)에 있다.

## Goals and Non-goals

- 바뀌지 않은 함수의 기계어 생성(최적화, 레지스터 할당, 인코딩)을 건너뛴다.
- 재사용 결과는 처음부터 컴파일한 결과와 같다. 캐시 때문에 실행 결과나 진단이 달라지지 않는다.
- 캐시가 없거나 손상되어도 빌드는 성공한다. 캐시는 성능에만 영향을 준다.
- 프런트엔드, MIR, Cranelift IR(CLIF) 생성과 링크는 줄이지 않는다. 출력 전체 재사용은 작업 공간 빌드 캐시가 맡는다.
- 단일 파일 빌드, JIT(`avocet test`), WASM은 대상이 아니다.

## Invariants

1. Cranelift 함수 캐시의 키는 그 함수에 대한 Cranelift 백엔드의 입력 전체다. 같은 키라면 같은 기계어가 나온다.
2. 함수 이름, 다른 함수와 데이터의 심볼은 키에 들어가지 않는다. 재사용할 때 현재 빌드의 심볼로 재배치를 다시 적용한다.
3. 팩 파일은 처음부터 끝까지의 무결성 해시가 맞고, 형식 번호와 신원 문자열이 같을 때만 읽는다. 아니면 비어 있는 것으로 본다.
4. 팩 파일은 다 쓴 임시 파일을 이름 바꾸기로 교체한다. 읽는 쪽은 이전 파일이나 새 파일 전체만 본다.
5. 캐시를 읽거나 쓰지 못해도 빌드는 실패하지 않는다.
6. 함수의 CLIF는 그 함수의 MIR과 그 함수가 쓰는 선언에만 의존한다. 같은 모듈의 다른 함수가 바뀌어도 달라지지 않는다.
   - 문자열 `.rodata` 전역 값은 함수가 처음 쓸 때, 쓰는 순서대로 선언한다.
   - AOT 트랩 번호(`trap_id`)는 함수마다 0부터 매긴다. AOT 트랩 보고는 종류와 번호만 담고, 번호는 도구가 의존하지 않는 값이다([RFC-0009](../../rfcs/0009-list-index-out-of-bounds.md)).
7. 같은 소스와 옵션은 캐시 상태와 관계없이 같은 바이트의 모듈 객체를 만든다. 다른 모듈에서 가져오는 함수는 이름 순으로 선언한다. 실행 파일은 링커의 빌드 ID 등 때문에 바이트가 같지 않을 수 있다.

## Data Structures

### 팩 파일

| 필드 | 내용 |
| --- | --- |
| 매직 | `AVOCETPK` |
| 형식 번호 | u32, 현재 1 |
| 신원 | 길이와 UTF-8 문자열. 캐시 종류와 그 키 밖의 의존성 |
| 항목 | 개수, 그리고 항목마다 키 길이·키·값 길이·값 |
| 무결성 | 앞의 모든 바이트의 SHA-256 |

[`object_cache.rs`](../../../crates/avocet-codegen-cranelift/src/object_cache.rs)가 읽기, 쓰기, 검증을 맡고 두 캐시가 함께 쓴다.

### 캐시 단위와 키

| 캐시 | 팩 파일 하나 | 항목 키 | 항목 값 | 신원 |
| --- | --- | --- | --- | --- |
| Cranelift | 모듈 × 타깃 | Cranelift가 계산한 함수 키(SHA-256, 아래) | Cranelift가 직렬화한 컴파일 결과(기계어, 재배치, 트랩·호출 위치, Cranelift 버전 표식) | `avocet-cranelift-functions` |
| LLVM | 모듈 | LLVM IR의 SHA-256 | 객체 파일 | `avocet-llvm-object-v2`, LLVM 컴파일러 경로와 `--version`, `avocet` 실행 파일 크기와 수정 시각 |

Cranelift 함수 키는 Cranelift `incremental-cache` 기능의 `compute_cache_key`가 만든다. 다음을 해시한다.

- 함수의 CLIF stencil: 시그니처, 명령, 상수, 블록 배치, 전역 값과 오프셋, 호출 대상의 번호(이름 제외)
- 대상 ISA 이름과 트리플
- 공용 플래그 전체(`opt_level`, `is_pic` 등)와 ISA 플래그 전체

값에 든 Cranelift 버전 표식이 현재 버전과 다르면 항목을 쓰지 않고 다시 컴파일한다.

## Algorithms

### Cranelift

1. 모듈을 컴파일할 때 `<모듈>.<타깃>.clif-pack`을 읽어 항목 표를 만든다.
2. 함수마다 CLIF를 만든 뒤 `compile_with_cache`를 호출한다. 키가 표에 있고 값이 역직렬화되면 그 결과에 현재 함수의 심볼을 적용해 쓴다(재사용). 없으면 컴파일하고 결과를 새 항목으로 넣는다.
3. 기계어와 재배치를 `define_function_bytes`로 객체에 넣는다. 처음부터 컴파일한 경우와 같은 경로다.
4. 모듈이 끝나면 이번 빌드가 쓴 항목(재사용한 것과 새로 만든 것)만 팩 파일에 다시 쓴다.

모든 함수 정의가 이 경로를 지난다. `ObjectModule`을 감싼 `CachedObjectModule`이 `Module` trait의 함수 정의만 바꾸고 나머지는 그대로 넘기기 때문이다. 런타임 도우미, 복제·해제 함수, `main` 래퍼도 같다.

### LLVM

모듈마다 `module-<모듈>.llvm-pack`에 항목 하나(키는 IR 해시)를 둔다. IR이 같으면 `clang`을 실행하지 않는다. 재사용 조건은 형식이 바뀌기 전과 같다. 이전 형식의 `*.llvm-object` 파일은 Release 작업 공간 빌드가 지운다.

## Interfaces and Contracts

- `BuildOptions::object_cache`: Cranelift 함수 캐시 디렉터리. CLI는 작업 공간의 `build`(실행 파일·정적 라이브러리·오브젝트)와 `run`에서 `target/<프로필>/cranelift-objects`를 넘긴다. Release 빌드에서 LLVM이 맡지 않은 함수도 이 캐시를 쓴다. 라이브러리 패키지의 Release 빌드도 실행 파일과 동일하게 `target/release/llvm-objects`와 `target/release/cranelift-objects`를 갱신·재사용한다.
- `BuildReport::cranelift_cache`: 재사용한 함수 수와 정의한 함수 수. 빌드 요약의 `object` 줄에 `cranelift-cache=k/m`으로 나온다. `--verbose`의 `codegen` 단계와 함께 보면 재사용 효과를 알 수 있다.

## 무효화와 의존성 추적

키가 백엔드 입력 전체이므로 의존성을 따로 기록하지 않는다. 결과에 영향을 주는 변경은 CLIF를 바꾸고, CLIF를 바꾸지 않는 변경은 결과에도 영향을 주지 않는다.

| 변경 | 다시 컴파일하는 것 |
| --- | --- |
| 없음 | 없음 |
| 함수 본문(트랩 위치 추가·삭제 포함) | 그 함수. 그 함수를 MIR에서 인라인한 호출자는 CLIF가 바뀌어 함께 다시 컴파일한다 |
| `@inline` 추가·삭제 | 인라인 여부가 바뀌는 호출자. 힌트를 단 함수 자신은 CLIF가 같으면 재사용한다 |
| 인라인된 함수의 본문 | 그 본문을 펼친 모든 호출자(같은 모듈. 모듈을 넘는 인라인은 없다) |
| 다른 모듈 함수의 시그니처·소유권 방식 | 그 함수를 부르는 함수(호출 시그니처가 CLIF에 있다) |
| 레코드·enum 배치 | 그 오프셋을 쓰는 함수(오프셋이 CLIF 상수다) |
| `@deprecated`·`@experimental`만 | 없음. 상태는 MIR에 없다([DESIGN-FE-002](../frontend/language-attributes.md)) |
| 줄 수를 바꾸는 편집(주석, 상태 Attribute 줄 추가 등) | 그 뒤에 있으며 소스 위치(줄·열)를 기계어에 상수로 담는 함수(리스트 인덱스 범위 검사). 위치가 없는 정수 오버플로 등의 트랩만 가진 함수는 재사용한다 |
| 다른 모듈 함수의 이름만 | 없음. 이름은 재배치로 다시 적용한다 |

### 컴파일러, 타깃, ABI, 옵션

- Cranelift 버전: 값의 버전 표식이 다르면 다시 컴파일한다.
- 대상 트리플과 ISA 확장(CPU 기능): 키에 들어간다. 팩 파일 이름에도 타깃을 넣어 교차 빌드가 서로의 팩을 덮어쓰지 않는다.
- 최적화 수준, PIC 등 Cranelift 플래그: 키에 들어간다.
- ABI와 호출 규약: 시그니처의 호출 규약과 인자 배치가 CLIF에 있다.
- `avocet` 변경: 코드 생성을 바꾸는 변경은 CLIF를 바꾼다. 따라서 Cranelift 캐시의 신원에는 실행 파일을 넣지 않는다. LLVM 캐시는 `avocet`이 `clang` 플래그를 정하므로 실행 파일을 신원에 넣는다.

### API 상태와 코드 생성의 독립 무효화

진단과 코드 생성은 키가 다르다. 작업 공간 빌드 캐시는 소스 내용이 키라서 상태 변경에 빗나가고 새 경고를 만든다. 객체 캐시는 CLIF나 LLVM IR이 키라서 같은 변경에도 재사용한다.

## Error Handling and Edge Cases

| 상황 | 동작 |
| --- | --- |
| 팩 파일 없음, 매직·형식·신원 불일치, 무결성 해시 불일치, 잘린 파일 | 빈 팩으로 보고 모두 다시 컴파일한 뒤 새 팩을 쓴다 |
| 항목 하나가 역직렬화되지 않음, 버전 표식 불일치 | 그 함수만 다시 컴파일한다 |
| 디렉터리를 만들거나 팩을 쓰지 못함(권한, 디스크 부족) | 임시 파일을 지우고 넘어간다. 빌드는 성공한다 |
| 같은 작업 공간의 빌드 두 개가 동시에 실행 | 모듈 팩은 이름 바꾸기로 통째로 교체된다. 나중에 끝난 빌드의 팩이 남고, 둘 다 유효하다 |
| 한 빌드 안의 병렬 모듈 컴파일 | 모듈마다 팩 파일이 달라 잠금이 필요 없다 |

## 용량 관리와 정리

- 팩 파일은 마지막 빌드가 쓴 항목만 담는다. 크기는 현재 프로그램의 기계어 크기에 비례하고, 지운 함수의 항목은 다음 빌드에서 사라진다.
- 모듈 하나에 타깃마다 팩 파일 하나다. 작업 공간 빌드는 끝날 때 같은 타깃에서 이번 빌드에 없는 모듈의 팩을 지운다.
- 디렉터리를 지우면 캐시가 비워진다. 다음 빌드는 처음 빌드와 같다.

## Performance Considerations

- 재사용해도 MIR 준비, CLIF 생성, 객체 작성, 링크는 남는다. 캐시가 줄이는 것은 함수별 백엔드 컴파일이다.
- 처음 빌드는 함수마다 키 해시, 결과 직렬화, 팩 쓰기가 더해진다. 측정값은 [w8 보고서](../../reports/release-validation/0.1.4-w8-language-attributes.md#증분-빌드-성능)에 있다.

## Testing and Verification

| 검증 | 테스트 |
| --- | --- |
| 팩 형식: 왕복, 손상·잘림·다른 신원·다른 형식은 빈 팩, 같은 타깃의 낡은 팩 정리 | [`object_cache.rs`](../../../crates/avocet-codegen-cranelift/src/object_cache.rs) 단위 테스트 |
| 변경 없음, 상태만 변경(진단 갱신), 본문 변경(트랩 추가), `@inline` 추가, 인라인된 함수 변경, 주석 줄 이동의 함수별 재사용 수와 실행 결과 | `unchanged_and_status_only_edits_reuse_all_cached_functions`, `body_edit_recompiles_only_the_changed_function`, `inline_hint_and_inlined_body_edits_recompile_only_affected_functions`, `comment_line_shift_without_position_constants_reuses_all_functions` ([`packages_object_cache_e2e.rs`](../../../crates/avocet-cli/tests/packages_object_cache_e2e.rs)) |
| 다른 모듈의 반환형 변경이 소스가 그대로인 호출자를 다시 컴파일 | `a_dependency_signature_change_recompiles_its_callers_in_other_modules` |
| 줄 이동이 위치를 담는 함수만 다시 컴파일하고 보고 위치가 새 줄 | `a_line_shift_recompiles_only_the_functions_that_report_a_position` |
| 캐시 빌드와 처음 빌드의 실행 결과·진단이 같고 모듈 객체가 바이트 단위로 같음 | `a_cached_build_matches_a_clean_build` |
| 바이트 뒤집힘·잘림·다른 형식·빈 팩은 그 모듈만 다시 컴파일하고 다시 쓰며, 쓸 수 없는 팩 경로에서도 빌드 성공 | `a_flipped_byte_pack_only_costs_a_recompile`, `a_truncated_pack_only_costs_a_recompile`, `a_foreign_format_pack_only_costs_a_recompile`, `an_empty_pack_only_costs_a_recompile`, `an_unwritable_pack_only_costs_a_recompile` |
| LLVM 객체 캐시 재사용 | `release_object_cache_reuses_objects_after_status_edit`, `release_object_cache_recompiles_module_when_inline_changes`, `release_object_cache_is_independent_of_other_modules_and_verbose` ([`cli_attributes_e2e.rs`](../../../crates/avocet-cli/tests/cli_attributes_e2e.rs)) |
| 라이브러리 패키지 Debug/Release 객체 캐시 갱신·재사용 | `single_library_package_debug_build_archives_all_modules_and_updates_cache`, `single_library_package_release_build_uses_llvm_and_caches_objects`, `single_module_library_package_debug_and_release` ([`packages_library_build_e2e.rs`](../../../crates/avocet-cli/tests/packages_library_build_e2e.rs)) |

## Implementation Status

[`object_cache.rs`](../../../crates/avocet-codegen-cranelift/src/object_cache.rs)(팩 저장소, `CachedObjectModule`), [`aot.rs`](../../../crates/avocet-codegen-cranelift/src/aot.rs)(모듈 객체 컴파일), CLI [`main.rs`](../../../crates/avocet-cli/src/main.rs)(캐시 위치, LLVM 팩, 요약)에 구현되어 있다.

## Known Limitations

- 함수 단위 메모리 캐시 `IncrementalProject`(테스트·벤치마크용)는 이 캐시와 별개다. 키도 MIR 지문으로 다르다.
- CLIF 생성 비용은 줄지 않는다. 변경이 없는 작업 공간은 작업 공간 빌드 캐시가 출력 전체를 재사용한다.

## Related Documents

[ADR-0023](../../adr/0023-persistent-object-cache.md) · [Cranelift 백엔드](cranelift.md) · [LLVM Release](llvm.md) · [작업 공간 빌드 캐시](../tooling/workspace-build-cache.md)
