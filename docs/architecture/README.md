# 시스템 구조

Avocet을 이루는 구성 요소의 책임과 관계를 설명한다. 알고리즘과 자료 구조는 [설계 문서](../design/README.md)에 있다.

| 문서 | 내용 |
| --- | --- |
| [system-overview.md](system-overview.md) | 소스에서 실행까지의 흐름, 크레이트 책임과 의존 방향 |
| [compiler.md](compiler.md) | 프런트엔드, MIR, 백엔드 선택, 증분 컴파일 |
| [runtime.md](runtime.md) | `avocet-rt`, HAL, WASI 런타임의 책임과 링크 방식 |
| [memory-management.md](memory-management.md) | MVS, Perceus, FBIP, CoW, 풀의 관계 |
| [heterogeneous-computing.md](heterogeneous-computing.md) | SIMD, GPU 커널, Fat Binary, 디스패치 |
| [ai-native-toolchain.md](ai-native-toolchain.md) | 진단, AI-JSON, MCP, LSP의 공유 구조 |
