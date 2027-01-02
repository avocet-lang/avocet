---
title: 표준 라이브러리의 선언은 내장 소스 한 곳에만 둔다
id: ADR-0036
type: adr
status: active
implementation: complete
since: v0.1.9
last-reviewed: 2027-01-02
related: [RFC-0026, DESIGN-STD-002]
---

# ADR-0036: 표준 라이브러리의 선언은 내장 소스 한 곳에만 둔다

## Context

표준 라이브러리 함수의 시그니처가 타입 검사, `.avo` 파일, 심볼 인덱스, 문서 목록에 따로 있었다. 문서에 있는 함수를 호출할 수 없거나, 동작하는 함수가 문서에 없었다. `.avo` 파일에 적은 계약은 실행되지 않았다. [조사 결과](../reports/0.1.9-w6-stdlib-declaration-survey.md)

## Decision

[RFC-0026](../rfcs/0026-avocet-stdlib-and-builtin-bindings.md)의 1단계를 승인한다(2027-01-02). `stdlib/std/*.avo`의 `extern fn`과 `extern struct`가 유일한 정의이고, 컴파일러는 이를 내장 구현에 연결한다. 승인하면서 다음을 확정했다.

| 항목 | 결정 |
| --- | --- |
| 계약 검사 | 계약이 있는 함수를 부르는 위치마다 검사 함수를 생성한다. 백엔드에 별도 구현을 두지 않는다 |
| 제네릭 함수의 계약 | `std.par.map`과 `zip_map`처럼 생성된 코드가 검사하는 것만 허용한다 |
| 진단 | 사용자 코드의 `extern struct`는 `E4036`, 내장 타입의 생성·대입·분해는 `E4037` |
| 내장 메서드 | 컴파일러 소스의 `builtin_methods/*.avo`에 한 번만 적는다 |
| `std` 패키지 이름 | 경고 기간 없이 매니페스트 오류로 거부한다 |

2단계(Avocet 본문 컴파일)와 3단계(기존 함수의 이전)는 승인하지 않는다.

## Alternatives

- **계약을 백엔드마다 검사한다.** 생성 함수의 호출 비용이 없지만 `old(...)`, 소유권, 취소를 네 번 구현해야 한다. 일반 함수와 의미가 달라질 위험도 있다.
- **함수마다 검사 함수를 하나만 만든다.** 코드가 작지만 트랩이 사용자에게 없는 파일을 가리킨다. 호출 위치를 숨은 인자로 넘기는 방법은 2단계에서 `std` 본문에 필요할 때 정한다.
- **시그니처를 연결 표에도 적고 비교한다.** 표만 읽어도 호출 방법을 알 수 있지만 원본이 둘이 된다.

RFC 전체의 대안은 [RFC-0026](../rfcs/0026-avocet-stdlib-and-builtin-bindings.md#alternatives)에 있다.

## Consequences

- 함수를 추가할 때 선언 하나와 연결 하나를 적는다. 어긋나면 `cargo xtask std verify-bindings`가 실패한다.
- 선언에 적은 계약이 실제로 검사된다. 검사 비용은 계약이 있는 함수만 낸다.
- 컴파일러가 시작할 때 선언을 읽으므로 짧은 `check`가 약 1 ms 길어졌다. [측정](../reports/benchmarks/0.1.9-stdlib-declarations-windows.md)
- 한 함수를 계약과 함께 아주 많은 위치에서 부르면 검사 함수도 그만큼 생긴다. 계약이 있는 비제네릭 함수를 공개할 때 실행 파일 크기를 다시 잰다.

## Related Documents

- [RFC-0026](../rfcs/0026-avocet-stdlib-and-builtin-bindings.md)
- [선언과 내장 구현의 연결](../design/stdlib/declarations-and-bindings.md)
