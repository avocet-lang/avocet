# 로컬 테스트 보고서

`python tools/run-local-tests.py`가 만들고 CI가 확인하는 파일이다. 실행할 때마다 덮어쓰며 직접 고치지 않는다. 실행 방법과 유효 조건은 [테스트 전략](../../quality/testing-strategy.md#로컬-테스트)에 있다.

| 파일 | 내용 |
| --- | --- |
| [latest.md](latest.md) | 읽기용 요약: 통과·실패·건너뜀 수, 속도 측정 결과, 가장 오래 걸린 테스트 |
| [latest.json](latest.json) | CI가 확인하는 원본: 소스 지문, 도구 버전, 검사별 결과 |
