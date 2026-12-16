---
title: 이기종 컴퓨팅 구조
id: ARCH-HET-001
type: architecture
status: active
implementation: partial
since: v0.1.0
last-reviewed: 2026-12-16
related: [ARCH-COMP-001, ARCH-RT-001, RFC-0003, RFC-0005]
---

# 이기종 컴퓨팅 구조

`std.par`의 `map`, `zip_map`, `reduce` 한 벌의 소스를 CPU SIMD와 GPU에서 실행한다.

## 경로

```text
std.par 호출
   │  E5010 검사: 커널은 힙 값과 참조 카운팅을 쓸 수 없다
   ├── 호스트 코드   런타임 SIMD 커널 또는 반복문
   └── 커널 분리     gpu.module
          ├── PTX      CUDA
          ├── SPIR-V   Vulkan
          └── MSL      Metal (f64 제외)
                │
                ▼
         실행 파일의 HAL 구역 (--fat)
                │
                ▼
         avocet-hal이 실행할 때 장치를 고른다
```

## 구성 요소의 책임

| 구성 요소 | 책임 |
| --- | --- |
| `avocet-mir` `kernel_safety` | 커널에서 장치가 실행할 수 없는 연산을 `E5010`으로 거부 |
| `avocet-codegen-mlir` | 커널 분리, 장치 코드 생성, 장치 코드와 매니페스트를 네이티브 구역으로 묶기 |
| `avocet-hal` | 드라이버를 동적으로 열고, 크기와 장치에 따라 디스패치하며, 버퍼 위치를 추적 |
| `avocet-rt` | CPU 경로와 텐서 연산 |

## 결정 규칙

- GPU 실행에는 빌드의 `--fat` 또는 `--strict-gpu`가 필요하다.
- 원소별 커널의 입출력 합계가 이산 GPU에서 64 KiB, 통합 메모리에서 16 KiB 이상일 때 GPU를 시도한다. 드라이버 오류나 메모리 부족이면 CPU로 전환한다.
- `--strict-gpu`는 크기와 관계없이 시도하고, 실패하면 CPU로 바꾸지 않고 종료 코드 `102`로 끝난다.
- `AVOCET_BACKEND`로 백엔드를 지정하고 `AVOCET_HAL_TRACE=1`로 선택 기록을 출력한다.
- 장치 코드는 곱셈과 덧셈을 FMA로 합치지 않아 CPU와 같은 반올림을 따른다.

사용자에게 보장하는 동작은 [명세 6.2절](../spec/avocet-spec.ko.md#62-mlir-데이터-병렬화-stdpar--cpu-simd--gpu-오프로드)에 있다.

## 현재 범위

PTX, SPIR-V, MSL 생성과 CUDA·Vulkan·Metal 디스패치가 구현되어 있다. CI의 GPU 실행 검증은 소프트웨어 Vulkan(lavapipe)을 쓴다. CUDA에서 PyTorch DLPack 왕복은 [백로그](../roadmap/backlog.md)에 남아 있다.
