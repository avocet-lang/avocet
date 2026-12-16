---
title: 런타임 구조
id: ARCH-RT-001
type: architecture
status: active
implementation: complete
since: v0.1.0
last-reviewed: 2026-12-16
related: [ARCH-SYS-001, ARCH-MEM-001, ARCH-HET-001, DESIGN-RT-001]
---

# 런타임 구조

## 구성

| 구성 요소 | 책임 | 연결 방식 |
| --- | --- | --- |
| [`avocet-rt`](../../runtime/avocet-rt/README.md) | 할당과 해제, 문자열·리스트·맵, 풀, 태스크, I/O, 네트워크, JSON, DB, Python 호출 | 네이티브 실행 파일에 정적으로 링크한다. JIT는 같은 함수를 심볼로 등록한다. |
| [`avocet-hal`](../../runtime/avocet-hal/README.md) | GPU 드라이버 탐색, 버퍼, 커널 디스패치 | `avocet-rt`가 포함한다. 드라이버는 실행할 때 연다. |
| `avocet-wasi` | WASI Preview 2의 파일, 경로, 시간 | 생성된 컴포넌트 안에 비공개 인스턴스로 연결한다. |

## 모듈별 역할

| 영역 | `runtime/avocet-rt/src` |
| --- | --- |
| 메모리 | `header`, `alloc`, `deferred`, `promote`, `pin` |
| 값 | `collections`, `core`, `values`, `arena` |
| 동시성 | `task` |
| 시스템 | `sys`, `stdin`, `process`, `media`, `net`, `db`, `json` |
| 외부 연동 | `callback`, `python`, `python_dlpack` |
| 수치 계산 | `simd`, `tensor` |
| 실행 진입점과 트랩 | `aot` |

## 컴파일러와의 경계

생성한 코드는 `avocet_`로 시작하는 C ABI 함수만 호출한다. Cranelift와 LLVM은 같은 함수를 같은 규칙으로 호출하므로 한 실행 파일에 섞을 수 있다. 객체 배치는 [객체 배치 설계](../design/memory/object-layout.md)가 정하며, 런타임과 두 백엔드가 함께 따른다. 배치를 바꾸면 세 곳과 WASM 방출기를 함께 바꾼다.

실행 중 계약 위반과 검사 실패는 `E30xx` 진단을 출력하고 프로세스를 끝낸다. JIT 테스트에서는 실행 중인 테스트의 실패로 기록한다.

## 배포

릴리스 아카이브는 CLI 옆의 `avocet-runtime` 폴더에 런타임을 둔다. Windows의 런타임은 Rust 라이브러리라서 링크할 때 같은 버전의 `rustc`가 필요하다. 다른 위치의 런타임은 `AVOCET_RT_DIR`로 지정한다. [설치 가이드](../guides/installation.md)
