# Hotfix: 문자열 캡처 클로저와 enum 풀의 작은 성능 저하

상태: `draft` | 담당: `미정` | 작성일: `2026-12-27`

## 문제

### 현재 동작

`v0.1.6`과의 값 저장 비교에서 두 작업이 한 플랫폼에서만 3%를 넘게 느려졌다. LLVM Release에서 같은 회차끼리 비교한 중앙값이다.

| 작업 | 플랫폼 | 15회 | 31회 재측정 | 다른 플랫폼(31회) |
| --- | --- | ---: | ---: | ---: |
| `closure_make_str` | Linux | +6.2% | +5.4% | −0.3% |
| `pool_msg` | Windows | +3.8% | +4.9% | +0.8% |

### 기대 동작

원인을 밝히고 `v0.1.6`의 +3% 안으로 되돌린다. 코드 배치의 차이처럼 고칠 수 없는 원인이면 근거를 기록한다.

### 재현

```sh
python tests/benchmarks/value_storage/measure_release_pair.py <v0.1.6-release> target/release <clang> <출력.json> \
  --only closure_make_str,pool_msg --runs 31
```

## 영향과 원인

- 영향받는 사용자·기능·타깃: 문자열을 캡처하는 클로저를 반복해서 만드는 Linux 프로그램, enum을 담은 풀을 반복해서 만드는 Windows 프로그램
- 원인 판단: 확인하지 않았다. 한 플랫폼에서만 나타나므로 할당 경로나 코드 배치의 영향일 수 있다.
- 근거: [Linux 측정](../reports/benchmarks/0.1.7-w12-value-storage-linux.json), [Windows 측정](../reports/benchmarks/0.1.7-w12-value-storage-windows.json)
- 명세상 제한인지 구현 결함인지: 미정

## 범위

### 포함

- 두 작업의 원인 커밋과 비용 확인

### 제외

- Cranelift Debug의 3% 안팎 변화

## 관련 계약과 설계

- 명세: 변경 없음
- 설계 또는 ADR: [공통 ReleasePlan](../design/memory/release-plan.md), [성능 목표](../quality/performance-targets.md)
- 기존 회귀 테스트·사례: [`closure_make_str.avo`](../../tests/benchmarks/value_storage/closure_make_str.avo), [`pool_msg.avo`](../../tests/benchmarks/value_storage/pool_msg.avo)

## 수정 계획

1. [ ] 두 버전의 LLVM IR과 런타임 호출을 비교한다.
2. [ ] IR이 같으면 `v0.1.6` 뒤의 런타임 변경을 커밋별로 잰다.
3. [ ] 원인을 고치거나, 고칠 수 없는 근거를 기록한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 성능 | 위 재현 명령, 두 플랫폼 | `v0.1.6` 대비 +3% 이내 또는 원인 기록 | 미실행 |
| 관련 회귀 | `cargo test -p avocet-rt` | 모두 통과 | 미실행 |

## 위험과 복구

- 회귀 가능성이 있는 영역: 클로저와 풀의 값 해제
- 실패 시 복구 또는 변경 되돌리기: 해당 변경만 되돌린다.
- 배포 순서나 호환성 제약(해당 시): 없음

## 결과

등록만 했다. 원인 조사와 수정은 수행하지 않았다.
