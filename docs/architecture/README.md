# 시스템 구조

Avocet을 이루는 구성 요소의 책임과 관계를 설명한다. 알고리즘과 자료 구조는 [설계 문서](../design/README.md)에 있다.

| 문서 | 내용 |
| --- | --- |
| [system-overview.md](system-overview.md) | 소스에서 실행까지의 흐름, 크레이트 책임과 의존 방향 |
| [module-diagram.md](module-diagram.md) | 패키지와 모듈의 의존 관계 다이어그램 |
| [compiler.md](compiler.md) | 프런트엔드, MIR, 백엔드 선택, 증분 컴파일 |
| [concrete-type.md](concrete-type.md) | 제네릭 단형화와 공통 계획 계층의 입력이 되는 구체 타입(`Ty`) 아키텍처 |
| [value-layouts.md](value-layouts.md) | 구체 타입의 메모리 크기·정렬·오프셋·표현을 정하는 `ValueLayouts` 아키텍처 |
| [map-value-plan.md](map-value-plan.md) | 네이티브 Map 저장·소유권·descriptor(`ValueDescriptorV1`) 계획 `MapValuePlan` 아키텍처 |
| [release-plan.md](release-plan.md) | 전 네이티브 위치의 저장·해제 분류를 단일화하는 공통 `ReleasePlan` 아키텍처(초안) |
| [value-eq-plan.md](value-eq-plan.md) | 구조적 동등 비교 계획 `ValueEqPlan`과 MIR 비교 함수 생성 아키텍처 |
| [runtime.md](runtime.md) | `avocet-rt`, HAL, WASI 런타임의 책임과 링크 방식 |
| [memory-management.md](memory-management.md) | MVS, Perceus, FBIP, CoW, 풀의 관계 |
| [heterogeneous-computing.md](heterogeneous-computing.md) | SIMD, GPU 커널, Fat Binary, 디스패치 |
| [ai-native-toolchain.md](ai-native-toolchain.md) | 진단, AI-JSON, MCP, LSP의 공유 구조 |
