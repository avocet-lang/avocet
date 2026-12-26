# Hotfix: 취소된 태스크가 await 없이 호출한 비동기 함수의 빈 결과

상태: `draft` | 담당: `미정` | 작성일: `2026-12-26`

## 문제

### 현재 동작

이미 취소된 태스크가 비동기 함수를 `await` 없이 호출하면 본문이 실행되지 않는다. 호출은 0이나 널 포인터를 정상 결과처럼 돌려주고 호출한 쪽은 계속 실행한다. 결과가 `Result`면 이를 읽는 `match`가 널을 역참조해 프로세스가 접근 위반으로 끝난다. 진단은 없다.

### 기대 동작

안전한 코드는 만들어지지 않은 값을 읽지 않는다. 취소된 태스크에서 이런 호출이 어떻게 끝나는지는 아래 결정이 먼저 필요하다.

### 재현

```avocet
async fn res(v: i64) -> Result<i64, str> {
    return Ok(v)
}

async fn body(n: i64) -> i64 {
    return await task.scope(|s| async {
        let h = s.spawn(|| async {
            while not task.is_cancelled() {
                let spin = n
            }
            let r = match res(4) {
                Ok(v) => v
                Err(e) => -1
            }
            println("r {r}")
            return n
        })
        task.sleep_ms(20)
        s.cancel()
        return 1
    })
}

async fn main() {
    println("{await body(1)}")
}
```

Windows x86-64에서 `avocet run`과 `avocet run --release`가 모두 `0xC0000005`로 끝난다. 호출이 리스트를 반환하면 비정상 종료 없이 길이가 0으로 읽힌다. 다른 플랫폼은 확인하지 않았다.

## 영향과 원인

- 영향: 네이티브 태스크 본문에서 비동기 함수를 `await` 없이 호출하는 코드. 취소 시점에 따라 나타나므로 간헐적이다. `await`를 붙인 호출은 직후의 취소 검사점이 결과를 읽기 전에 태스크를 끝내므로 해당하지 않는다.
- 원인: [`drive_poll`](../../runtime/avocet-rt/src/task.rs)은 토큰이 이미 취소됐으면 poll을 부르지 않고 미완료를 돌려준다. 두 백엔드의 래퍼는 그때 0을 반환한다. 취소 검사점은 `await`와 `task.sleep_ms` 뒤에만 있다.
- 확인할 것: 동기 함수나 `defer` 본문에서 비동기 함수를 부르는 경우, 중단된 호출이 도중에 취소된 경우.

## 범위

### 포함

- 취소된 호출의 의미 결정, 영문·한국어 명세 반영, 공통 MIR과 두 네이티브 백엔드의 수정, 회귀 테스트.

### 제외

- [취소 테스트의 간헐 실패](2026-12-26-async-cancellation-test-flakiness.md).

## 관련 계약과 설계

- 명세: [구조적 동시성](../spec/avocet-spec.ko.md#61-구조적-동시성--defer)은 태스크가 중단 지점에서 취소에 응답한다고만 적는다. `await` 없는 호출이 중단 지점인지는 정하지 않는다.
- 설계: [LLVM 코루틴](../design/codegen/llvm.md), [소유권](../design/memory/perceus.md).

## 수정 계획

1. [ ] [백로그의 결정 항목](../roadmap/backlog.md#검토-필요)을 확정한다. 후보는 `await` 없는 호출도 취소 검사점으로 보는 것, 본문을 끝까지 실행하는 것, `await` 없는 호출을 진단하는 것이다.
2. [ ] 결정을 명세와 설계에 적고 공통 계층에서 구현한다.
3. [ ] 태스크 본문, 동기 함수, `defer`에서의 호출을 JIT·Debug·LLVM Release와 엄격 할당 감사로 검증한다.

## 검증 및 완료 조건

| 확인 항목 | 명령 또는 근거 | 완료 기준 | 결과 |
| --- | --- | --- | --- |
| 재현 사례 | 위 소스를 세 네이티브 경로로 실행 | 비정상 종료 없이 결정된 결과와 일치 | 수정 전: JIT·Release 접근 위반 |
| 관련 회귀 | 비동기 CLI 테스트와 엄격 할당 감사 | 새 실패 0건 | 미실행 |
| 문서 검사 | `.venv/Scripts/python.exe tools/check-docs.py` | 문제 0건 | 미실행 |

## 위험과 복구

- 취소 검사점을 늘리면 취소 뒤에 실행되던 코드가 실행되지 않을 수 있다. `defer` 안의 정리 코드는 따로 정해야 한다.

## 결과

아직 구현하지 않았다. [비동기 프레임 hotfix](completed/2026-12-26-native-async-frame-support.md)를 검증하다 발견했으며 그 수정 전부터 있던 결함이다.
