# 백로그

버전을 정하지 않은 작업이다. 시작할 때 [마일스톤](milestone.md)으로 옮기고, 필요한 명세나 설계를 먼저 쓴다.

## 언어

- `type` 별칭과 `break`·`continue`. 반복문 제어는 중첩 루프, `defer`, 참조 해제, WASM을 함께 검증한다.
- `where` 절과 `@derive`. 필요성이 확인될 때까지 보류한다.
- 메서드 참조, 트레이트 객체.
- 맵의 순회. 순서와 순회 중 변경 규칙을 먼저 정한다.

## 컴파일러와 백엔드

- 남은 18개 함수의 [LLVM 하강](../design/codegen/llvm.md#known-limitations). 비동기, 문자열 순회, 시스템 모듈이 해당한다.
- Release의 Cranelift 자동 전환 제거. LLVM이 없을 때의 설치 안내와 오류 동작을 먼저 정한다. [초기 제안](../archive/historical-plans/llvm-lowering-completion-plan.md#l8-release-자동-fallback-제거-및-정책-전환-p0-최종-단계)
- WASM의 `?`, `defer`, 전역 `const`, 맵, 트레이트 메서드, 문자열 메서드, 함수 값. [현재 범위](../reference/target-support.md#언어-기능)
- `u64` 함수 값과 `Id<T>` 캡처. [함수 값의 제한](../design/codegen/function-values.md#known-limitations)
- `check`에 타깃을 지정하는 방법. 지금은 WASI 미지원을 빌드할 때만 알 수 있다.

## 표준 라이브러리

확장 전에 정할 계약은 [API 호환성](../design/stdlib/api-compatibility.md#interfaces-and-contracts), 검토 배경은 [0.1.0 동결 전 검토](../archive/historical-plans/stdlib-api-review-before-v0.1.0-freeze.md)에 있다.

- `std.net`의 `[u8]` 읽기와 쓰기, UTF-8 변환.
- 크기를 제한한 읽기와 청크 I/O, 파일 핸들, 고유 임시 파일.
- HTTP 요청·응답 값 타입, 연결 재사용, 서버의 단계별 종료.
- WebSocket. 표준 라이브러리와 별도 패키지 중 위치를 정한다.
- 장기 실행 프로세스, 스트리밍, 자식 프로세스 트리 제어.
- JSON의 유연한 디코딩, DB의 타입 있는 바인딩.

## 도구

- OS가 직접 실행하는 스크립트 런처. 인자 전달과 종료 상태가 `avocet run`과 같아야 한다.
- 패키지 채널(Homebrew, Cargo, WinGet) 배포.
- 원격 패키지 레지스트리.

## 검증

- CUDA 러너에서 PyTorch DLPack 왕복(GPU-5).
- C `-O3`와 Rust 대비 CPU 성능 재측정과 미달 사유 공개(REL-2).
- `Id<T>` 그래프의 최대 메모리 사용량.
- 현재 명세를 사용한 LLM 자가 치유율 재측정. 기존 기록은 이전 명세 기준이다.
- 표준 라이브러리 핵심 API의 테스트와 계약 범위 수치.
- 릴리스 사이의 공개 심볼 자동 비교.
- 명세의 코드 블록 컴파일 검사.
