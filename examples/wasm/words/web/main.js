import { load } from "./word-count.js";

const element = (id) => document.getElementById(id);
const [text, limit, result, run, output, status] =
  ["text", "limit", "result", "run", "output", "status"].map(element);

const print = (chunk) => output.append(chunk);

try {
  const app = await load("../target/wasm32-wasip2/word-count.wasm", print);

  const update = () => {
    const rows = app.topWords(text.value, limit.valueAsNumber || 0).map(({ word, count }) => {
      const row = document.createElement("tr");
      for (const value of [word, count]) row.insertCell().textContent = value;
      return row;
    });
    result.replaceChildren(...rows);
  };
  text.addEventListener("input", update);
  limit.addEventListener("input", update);
  run.addEventListener("click", () => {
    output.textContent = "";
    app.main();
  });

  update();
  run.disabled = false;
  status.textContent = "";
} catch (error) {
  status.textContent = `WASM 모듈을 실행하지 못했습니다. 먼저 패키지를 빌드했는지 확인하세요. (${error.message})`;
}
