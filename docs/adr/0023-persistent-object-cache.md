---
title: Cranelift 객체를 함수 단위로 CLIF를 키로 하여 디스크에 보관한다
id: ADR-0023
type: adr
status: active
implementation: complete
since: v0.1.4
last-reviewed: 2026-12-22
related: [DESIGN-CG-007, DESIGN-TOOL-005, ADR-0003, ADR-0020]
---

# ADR-0023: Cranelift 객체를 함수 단위로 CLIF를 키로 하여 디스크에 보관한다

## Context

작업 공간 빌드 캐시는 출력 전체를 재사용하거나 아무것도 재사용하지 않는다. Release는 모듈 LLVM 객체를 LLVM IR을 키로 보관해 바뀐 모듈만 `clang`으로 컴파일한다. Debug와 Release의 Cranelift 함수는 빌드 사이에 남는 것이 없어서 함수 하나나 `@deprecated` 하나만 바꿔도 모든 함수를 다시 컴파일했다. 메모리 안의 `IncrementalProject`는 MIR 지문을 키로 쓰는데, 지문에 소스 위치가 없어 트랩 위치가 바뀐 함수를 재사용할 수 있다. 그래서 실제 빌드에는 쓸 수 없다.

## Decision

- Cranelift 결과는 함수 단위로 보관한다. 키는 Cranelift `incremental-cache` 기능의 함수 키, 곧 CLIF stencil과 대상 ISA·플래그다. 이름과 심볼은 재사용할 때 다시 적용하고, Cranelift 버전이 다르면 다시 컴파일한다.
- `ObjectModule`을 감싼 `Module` 구현이 함수 정의를 캐시 경로로 보낸다.
- 함수의 CLIF가 다른 함수에 의존하지 않게 코드 생성기를 고친다. 문자열 전역 값은 처음 쓸 때 선언하고, AOT 트랩 번호는 함수마다 0부터 매긴다. 전에는 모듈의 모든 문자열을 해시 순서로 모든 함수에 선언했고, 트랩 번호를 모듈 전체에서 이어 매겨 트랩 하나를 더하면 뒤의 함수가 모두 바뀌었다. 가져오는 함수도 이름 순으로 선언해 객체가 결정적이 된다.
- 저장은 모듈 × 타깃마다 팩 파일 하나다. 팩에는 형식 번호, 신원, 무결성 해시가 있고 이름 바꾸기로 교체한다. LLVM 객체 캐시도 같은 팩 형식으로 옮긴다.
- 작업 공간 `build`·`run`의 Debug와 Release(LLVM이 맡지 않은 함수)에 적용한다.

RFC는 쓰지 않는다. 언어 의미, 공개 명세, 진단은 바뀌지 않고 내부 빌드 산출물의 형식만 정한다.

## Alternatives

- **모듈 객체를 MIR 지문으로 보관한다.** 모듈 객체는 다른 모듈의 시그니처, 배치, 네이티브 export, 제네릭 인스턴스에도 의존한다. 정확하게 하려면 그 의존성을 모두 지문에 넣어야 하는데, 하나라도 빠지면 틀린 기계어를 재사용한다. 하나만 바뀌어도 모듈 전체를 다시 컴파일한다.
- **함수 단위 MIR 지문(`IncrementalProject` 방식).** CLIF 생성까지 건너뛸 수 있지만 같은 이유로 의존성을 빠짐없이 적어야 한다. 지금 지문은 소스 위치를 빼므로 트랩 위치가 틀릴 수 있다.
- **모듈 CLIF 전체를 키로 객체를 보관한다.** 정확하지만 함수 하나가 바뀌면 모듈 전체를 다시 컴파일한다.
- **캐시 없음.** Debug 증분 빌드가 프로그램 크기에 비례해 느려진다.

선택한 방식은 키가 백엔드 입력 그 자체라서 의존성 추적이 필요 없고 틀린 재사용이 생기지 않는다. 비용은 CLIF 생성을 매번 한다는 것이다.

## Consequences

- 의존성이 늘어난다: `postcard`, `sha2`와 그 의존성(`cobs`, `embedded-io`, `digest` 등). 모두 Cranelift 선택 기능이 쓰는 것이다.
- 처음 빌드는 함수마다 키 해시, 결과 직렬화, 팩 쓰기 비용이 더해진다.
- LLVM 객체 캐시의 파일 형식이 바뀌어 기존 `*.llvm-object` 파일은 한 번 빗나간다. Release 작업 공간 빌드가 그 파일을 지운다.
- AOT 트랩 보고의 `trap_id`가 모듈 일련번호에서 함수 안의 번호로 바뀐다. RFC-0009에 따라 도구는 이 번호에 의존하지 않는다.
- CLIF 생성 비용이 커지면 MIR 수준 캐시를 다시 검토한다. 그때는 의존성 지문을 이 캐시의 키로 검증할 수 있다.

## Related Documents

[DESIGN-CG-007 영속 객체 캐시](../design/codegen/object-cache.md) · [DESIGN-TOOL-005 작업 공간 빌드 캐시](../design/tooling/workspace-build-cache.md) · [ADR-0003](0003-dual-native-backend.md)
