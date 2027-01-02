# `stdlib/std`

Avocet 표준 라이브러리 루트 네임스페이스(`std.*`)의 선언이 있는 디렉터리입니다. 모듈별 역할과 선언을 고치는 방법은 상위 [`stdlib/README.md`](../README.md)를 참고하세요.

네이티브 `std.fs`의 `read_text_async(path)`와 `write_text_async(path, text)`는 워커 풀에서 UTF-8 파일을 읽고 씁니다. `await`로 결과를 받고, 읽기는 `Result<str, str>`, 쓰기는 `Result<(), str>`를 반환합니다.

네이티브 `std.process.run(program, args, input, timeout_ms, max_output_bytes)`은 자식에 바이트를 전달하고 stdout·stderr와 종료 상태를 반환합니다. 시간과 출력 크기 제한은 호출에서 지정합니다. [서브프로세스 명세](../../docs/spec/avocet-spec.ko.md#서브프로세스)
