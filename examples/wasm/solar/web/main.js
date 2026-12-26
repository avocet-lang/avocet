// The page: controls, the shared clock and camera, statistics and the benchmark. The engines run
// in `worker.js`; this file only tells both of them which step to reach.

import { Chart } from "./chart.js";
import { LiveStatistics, summarize } from "./statistics.js";

const WASM_URL = new URL("../target/wasm32-wasip2/solar.wasm", import.meta.url).href;
const DT = 0.5; // days for a step
const STEPS_PER_SECOND = 60; // at 1x
const ROUNDS = 10; // of the benchmark
const CAMERA = { yaw: -1.1, pitch: 0.62, distance: 16 };

const $ = (id) => document.getElementById(id);
const style = getComputedStyle(document.documentElement);

// One engine in its worker, with its panel on the page.
class Engine {
  constructor(key, name) {
    Object.assign(this, { key, name, color: style.getPropertyValue(`--${key}`).trim() });
    this.panel = document.querySelector(`[data-engine="${key}"]`);
    this.canvas = this.panel.querySelector("canvas");
    this.statistics = new LiveStatistics();
    this.step = 0;
    this.answers = new Map();
    this.worker = new Worker(new URL("worker.js", import.meta.url), { type: "module" });
    this.worker.onmessage = ({ data }) => this.#receive(data);
    this.worker.onerror = (event) => fail(event.message || "worker를 시작하지 못했습니다.");
  }

  send(type, message, transfer = []) {
    this.worker.postMessage({ ...message, type }, transfer);
  }

  call(type, message, transfer) {
    const id = nextId++;
    return new Promise((resolve, reject) => {
      this.answers.set(id, { resolve, reject });
      this.send(type, { ...message, id }, transfer);
    });
  }

  #receive(data) {
    if (data.type === "frame") {
      if (data.run !== run) return;
      this.step = data.step;
      this.statistics.add(data, performance.now());
      return;
    }
    const waiting = this.answers.get(data.id);
    this.answers.delete(data.id);
    if (data.type === "answer") waiting.resolve(data.result);
    else if (waiting) waiting.reject(new Error(data.message));
    else fail(`${this.name}: ${data.message}`);
  }
}

let nextId = 0;
let run = 0;
let count = 0;
let playing = false;
let goal = 0; // the step both engines go to
let clock = 0; // the same with a fraction
let checked = false; // whether the states were compared at this step
let benchmark = null; // the last result
let cancelled = false;
let benching = false;
let failed = false;

const avocet = new Engine("avocet", "Avocet WASM");
const js = new Engine("js", "JavaScript");
const engines = [avocet, js];
const chart = new Chart($("chart").querySelector("canvas"), $("tooltip"), engines);
let chartTime = 0;

// ---- Simulation ----

// Starts both engines at the same initial state.
async function reset({ live = true } = {}) {
  setPlaying(false);
  checked = true; // no comparison until both engines are at the new state
  $("simulation-controls").disabled = true;
  $("benchmark").disabled = !benching;
  run += 1;
  count = Number($("count").value);
  goal = clock = 0;
  setStatus(`천체 ${format(count)}개의 초기 상태를 만드는 중…`);
  const settings = { run, dt: DT, live };
  const { initial, ...first } = await avocet.call("reset", { ...settings, count });
  const buffers = Object.values(initial).map((values) => values.buffer);
  const second = await js.call("reset", { ...settings, initial }, buffers);
  avocet.info = first;
  js.info = second;
  for (const engine of engines) engine.step = 0;
  clearStatistics();
  const states = await compare();
  engines.forEach((engine, i) => (engine.start = states[i].statistics));
  if (!benching) {
    $("simulation-controls").disabled = false;
    $("benchmark").disabled = false;
  }
}

function setPlaying(value) {
  playing = value;
  checked = false;
  $("play").textContent = playing ? "일시 정지" : goal > 0 ? "계속" : "시작";
  if (playing) setStatus("시뮬레이션 실행 중");
}

// Compares every bit of the two states.
async function compare() {
  checked = true;
  const at = run;
  const states = await Promise.all(engines.map((engine) => engine.call("check")));
  if (at !== run || playing) return states;
  const [a, b] = states;
  const same = a.step === b.step && a.digest === b.digest;
  setStatus(
    same
      ? `두 엔진의 상태가 비트 단위로 같습니다 (${format(a.step)} 스텝, 해시 ${a.digest})`
      : `두 엔진의 상태가 다릅니다 (Avocet ${a.step} 스텝, JavaScript ${b.step} 스텝)`,
    same ? "good" : "bad",
  );
  return states;
}

let before = performance.now();
function tick(now) {
  requestAnimationFrame(tick);
  const elapsed = Math.min(now - before, 100) / 1000;
  before = now;
  const slowest = Math.min(...engines.map((engine) => engine.step));
  if (playing) {
    // The clock waits for the slower engine, so both panels show nearly the same day.
    const rate = STEPS_PER_SECOND * Number($("speed").value);
    clock = Math.min(clock + rate * elapsed, slowest + Math.max(2, rate / 15));
    if (Math.floor(clock) > goal) {
      goal = Math.floor(clock);
      for (const engine of engines) engine.send("goal", { run, step: goal });
    }
  } else if (!checked && !benching && engines.every((engine) => engine.step === goal)) {
    compare().catch(fail);
  }
}

// ---- Camera ----

let camera = { ...CAMERA };

function sendView() {
  const view = {
    ...camera,
    trails: $("trails").checked,
    compressed: $("scale").value === "compressed",
    pixelRatio: devicePixelRatio,
  };
  // Both canvases get the size of the first one, so they show the same picture.
  view.width = Math.max(1, Math.round(avocet.canvas.clientWidth * devicePixelRatio));
  view.height = Math.max(1, Math.round(avocet.canvas.clientHeight * devicePixelRatio));
  // The solar system is about 7 units wide in the compressed view and 50 AU wide in the other.
  if (!view.compressed) view.distance *= 7;
  for (const engine of engines) engine.send("view", { view });
}

function connectCamera(canvas) {
  canvas.addEventListener("pointerdown", (event) => canvas.setPointerCapture(event.pointerId));
  canvas.addEventListener("pointermove", (event) => {
    if (!canvas.hasPointerCapture(event.pointerId)) return;
    camera.yaw -= event.movementX * 0.006;
    camera.pitch = clamp(camera.pitch + event.movementY * 0.006, -1.55, 1.55);
    sendView();
  });
  canvas.addEventListener(
    "wheel",
    (event) => {
      event.preventDefault();
      camera.distance = clamp(camera.distance * Math.exp(event.deltaY * 0.001), 0.8, 120);
      sendView();
    },
    { passive: false },
  );
}

// ---- Statistics ----

function clearStatistics() {
  for (const engine of engines) engine.statistics.clear();
  chartTime = 0;
  chart.clear();
  showStatistics(false);
}

function showStatistics(advance = true) {
  const now = performance.now();
  const point = { t: (chartTime += advance ? 0.25 : 0) };
  for (const engine of engines) {
    const recent = engine.statistics.takeRecent();
    if (recent !== null) engine.recent = recent;
    if (engine.statistics.samples.length === 0) engine.recent = NaN;
    point[engine.key] = recent;
    engine.live = summarize(engine.statistics.samples, count);
    const { live, info } = engine;
    const days = engine.step * DT;
    const values = [
      ["FPS", format(engine.statistics.fps(now)), ""],
      ["물리 계산", milliseconds(engine.recent), "ms/스텝"],
      ["평균", milliseconds(live.meanMs), "ms"],
      ["P95", milliseconds(live.p95Ms), "ms"],
      ["P99", milliseconds(live.p99Ms), "ms"],
      ["처리 가능 스텝", format(live.stepsPerSecond), "/초"],
      ["천체 처리량", millions(live.bodiesPerSecond), "백만/초"],
      ["상태 메모리", mebibytes(info?.memory.state), "MiB"],
      [
        engine === avocet ? "WASM 메모리 전체" : "TypedArray 전체",
        mebibytes(info?.memory.total),
        "MiB",
      ],
      ["시뮬레이션 시간", format(days / 365.25, 2), `년 · ${format(engine.step)} 스텝`],
    ];
    showList(engine.panel.querySelector("dl"), values);
    engine.panel.querySelector("h2 small").textContent = `천체 ${format(count)}개`;
  }
  const ratio = avocet.live.meanMs / js.live.meanMs;
  $("ratio-value").textContent = Number.isFinite(ratio) ? `${ratio.toFixed(2)}×` : "–";
  $("ratio-text").textContent = Number.isFinite(ratio)
    ? `${describe(ratio)} (실시간 평균, 두 엔진이 동시에 실행됨)`
    : "시뮬레이션을 시작하면 평균 시간으로 계산합니다.";
  const some = Number.isFinite(ratio) || benchmark !== null;
  $("download-json").disabled = $("download-csv").disabled = !some;
  if (advance && playing) chart.add(point);
}

function showList(list, values) {
  if (list.children.length === 0) {
    for (const _ of values) {
      const row = list.appendChild(document.createElement("div"));
      row.append(document.createElement("dt"), document.createElement("dd"));
    }
  }
  values.forEach(([name, value, unit], i) => {
    const [term, description] = list.children[i].children;
    term.textContent = name;
    const small = document.createElement("small");
    small.textContent = ` ${unit}`;
    description.replaceChildren(value, small);
  });
}

// What a time ratio means in words.
function describe(ratio) {
  if (Math.abs(ratio - 1) < 0.02) return "두 엔진의 시간이 거의 같습니다";
  return ratio > 1
    ? `Avocet이 JavaScript보다 ${ratio.toFixed(2)}배 오래 걸립니다`
    : `Avocet이 JavaScript보다 ${(1 / ratio).toFixed(2)}배 빠릅니다`;
}

// ---- Benchmark ----

// Measures the physics alone: nothing is drawn, and only one engine runs at a time.
async function runBenchmark() {
  benching = true;
  cancelled = false;
  $("benchmark").textContent = "벤치마크 중단";
  try {
    await reset({ live: false });
    const progress = (text) => setStatus(`벤치마크: ${text}`);

    // Warm up, so that the browser has compiled both engines with its optimizing compiler.
    progress("준비 실행");
    const warm = await avocet.call("bench", { batch: 1, atLeastMs: 800 });
    const steps = warm.times.length;
    const other = await js.call("bench", { batch: 1, samples: steps });
    // The later half is near the final speed. A batch lasts at least 2 ms, well above the
    // resolution of the timer, and both engines run the same batches.
    const late = [warm, other].map(({ times }) => mean(times.slice(steps >> 1)));
    const batch = Math.max(1, Math.ceil(2 / Math.max(Math.min(...late), 0.001)));
    const samples = clamp(Math.round(300 / (Math.max(...late) * batch)), 3, 100);

    const times = new Map(engines.map((engine) => [engine, []]));
    for (let round = 0; round < ROUNDS && !cancelled; round++) {
      progress(`${round + 1}/${ROUNDS} 라운드`);
      // The order changes every round, so that neither engine always runs first.
      for (const engine of round % 2 ? [js, avocet] : [avocet, js]) {
        times.get(engine).push((await engine.call("bench", { batch, samples })).times);
      }
    }
    if (cancelled) return;

    progress("결과 확인");
    const convert = [];
    for (const engine of engines) convert.push(await engine.call("convert", { samples: 20 }));
    const states = await compare();
    const measured = engines.map((engine, i) => {
      const rounds = times.get(engine);
      const { statistics } = states[i];
      return {
        engine: engine.name,
        ...summarize(rounds.flat().map((ms) => ({ ms, steps: batch })), count),
        setupMs: engine.info.setupMs,
        convertMs: mean(convert[i].times),
        stateBytes: convert[i].memory.state,
        totalBytes: convert[i].memory.total,
        energyChange: statistics.energy / engine.start.energy - 1,
        angularMomentumChange: statistics.angularMomentum / engine.start.angularMomentum - 1,
        asteroidEnergyChange: statistics.asteroidEnergy / engine.start.asteroidEnergy - 1,
        digest: states[i].digest,
        roundMeansMs: rounds.map((round) => mean(round) / batch),
        samplesMs: rounds.flat().map((ms) => ms / batch),
      };
    });
    const [a, b] = measured;
    const ratios = a.roundMeansMs.map((ms, i) => ms / b.roundMeansMs[i]);
    benchmark = {
      bodies: count,
      dtDays: DT,
      warmupSteps: steps,
      rounds: ROUNDS,
      stepsPerSample: batch,
      totalSteps: states[0].step,
      identicalState: states[0].digest === states[1].digest,
      meanTimeRatio: a.meanMs / b.meanMs,
      roundRatioRange: [Math.min(...ratios), Math.max(...ratios)],
      engines: measured,
    };
    showBenchmark();
  } finally {
    benching = false;
    $("benchmark").textContent = "물리 전용 벤치마크";
  }
}

function showBenchmark() {
  const { engines: measured, roundRatioRange, meanTimeRatio } = benchmark;
  const rows = [
    ["평균 (ms/스텝)", "meanMs", milliseconds, true],
    ["중앙값 (ms/스텝)", "medianMs", milliseconds, true],
    ["P95 (ms/스텝)", "p95Ms", milliseconds, true],
    ["P99 (ms/스텝)", "p99Ms", milliseconds, true],
    ["초당 스텝", "stepsPerSecond", (value) => format(value), true],
    ["천체 처리량 (백만/초)", "bodiesPerSecond", millions, true],
    ["렌더링 좌표 변환 (ms)", "convertMs", milliseconds, true],
    ["상태 메모리 (MiB)", "stateBytes", mebibytes, false],
    ["엔진 메모리 전체 (MiB)", "totalBytes", mebibytes, false],
    ["행성 에너지의 상대 변화", "energyChange", (value) => value.toExponential(2), false],
  ];
  $("results").hidden = false;
  $("results").querySelector("tbody").replaceChildren(
    ...rows.map(([name, key, show, compared]) => {
      const row = document.createElement("tr");
      const [a, b] = measured.map((engine) => engine[key]);
      const head = document.createElement("th");
      head.scope = "row";
      head.textContent = name;
      row.append(head);
      for (const text of [show(a), show(b), compared ? `${(a / b).toFixed(2)}×` : ""]) {
        row.appendChild(document.createElement("td")).textContent = text;
      }
      return row;
    }),
  );
  $("results-settings").textContent =
    `천체 ${format(benchmark.bodies)}개, 표본 ${format(measured[0].samples)}개 × ${benchmark.stepsPerSample}스텝, 준비 ${format(benchmark.warmupSteps)}스텝`;
  const range = roundRatioRange.map((ratio) => ratio.toFixed(2)).join("~");
  $("results-text").textContent =
    `${describe(meanTimeRatio)} (라운드별 비율 ${range}×). ` +
    (benchmark.identicalState
      ? `${format(benchmark.totalSteps)} 스텝 뒤 두 상태가 비트 단위로 같습니다.`
      : "두 상태가 다르므로 이 결과를 비교에 쓸 수 없습니다.");
}

// ---- Download ----

function report() {
  const live = engines.map((engine) => ({
    engine: engine.name,
    ...engine.live,
    stateBytes: engine.info.memory.state,
    totalBytes: engine.info.memory.total,
    simulatedDays: engine.step * DT,
  }));
  return {
    time: new Date().toISOString(),
    environment: {
      userAgent: navigator.userAgent,
      logicalCores: navigator.hardwareConcurrency,
      crossOriginIsolated,
    },
    live: Number.isFinite(live[0].meanMs) ? { bodies: count, dtDays: DT, engines: live } : null,
    benchmark,
  };
}

function reportCsv() {
  const { live, benchmark: bench } = report();
  const columns = ["samples", "steps", "meanMs", "medianMs", "p95Ms", "p99Ms", "stepsPerSecond", "bodiesPerSecond", "stateBytes", "totalBytes", "convertMs", "setupMs", "energyChange", "digest"];
  const rows = Object.entries({ live, benchmark: bench }).flatMap(([mode, result]) =>
    (result?.engines ?? []).map((engine) =>
      [mode, engine.engine, result.bodies, ...columns.map((name) => engine[name] ?? "")].join(","),
    ),
  );
  return [["mode", "engine", "bodies", ...columns].join(","), ...rows, ""].join("\n");
}

function download(text, type, extension) {
  const link = document.createElement("a");
  link.href = URL.createObjectURL(new Blob([text], { type }));
  link.download = `avocet-solar-${count}.${extension}`;
  link.click();
  setTimeout(() => URL.revokeObjectURL(link.href), 1000);
}

// ---- Page ----

function format(value, digits = 0) {
  if (!Number.isFinite(value)) return "–";
  return value.toLocaleString("en-US", { minimumFractionDigits: digits, maximumFractionDigits: digits });
}
function milliseconds(value) {
  return format(value, value < 1 ? 4 : 2);
}
function millions(value) {
  return format(value / 1e6, 1);
}
function mebibytes(value) {
  return format(value / 2 ** 20, 1);
}
function mean(values) {
  return values.reduce((sum, value) => sum + value, 0) / values.length;
}
function clamp(value, low, high) {
  return Math.min(high, Math.max(low, value));
}

function setStatus(text, kind = "") {
  if (failed) return;
  $("status").textContent = text;
  $("status").className = kind;
}

// An engine that failed has no usable state, so the page stops.
function fail(error) {
  setStatus(`오류: ${error?.message ?? error}`, "bad");
  failed = true;
  playing = false;
  $("simulation-controls").disabled = $("benchmark").disabled = true;
}

function connectControls() {
  const restart = () => reset().catch(fail);
  $("play").onclick = () => setPlaying(!playing);
  $("restart").onclick = restart;
  $("count").onchange = restart;
  $("clear").onclick = clearStatistics;
  $("trails").onchange = $("scale").onchange = sendView;
  $("camera").onclick = () => {
    camera = { ...CAMERA };
    sendView();
  };
  $("benchmark").onclick = () => {
    if (benching) cancelled = true;
    // The page goes back to a new simulation after the benchmark.
    else runBenchmark().then(() => reset()).catch(fail);
  };
  $("download-json").onclick = () =>
    download(JSON.stringify(report(), null, 2), "application/json", "json");
  $("download-csv").onclick = () => download(reportCsv(), "text/csv", "csv");
  for (const { canvas } of engines) connectCamera(canvas);
  new ResizeObserver(sendView).observe(avocet.canvas);
}

function showLegend() {
  $("legend").replaceChildren(
    ...engines.map(({ name, color }) => {
      const item = document.createElement("span");
      const swatch = document.createElement("i");
      swatch.style.background = color;
      item.append(swatch, name);
      return item;
    }),
  );
}

async function start() {
  if (!HTMLCanvasElement.prototype.transferControlToOffscreen) {
    throw new Error("이 브라우저는 OffscreenCanvas를 지원하지 않습니다.");
  }
  const found = await fetch(WASM_URL, { method: "HEAD" });
  if (!found.ok) {
    throw new Error(
      "solar.wasm이 없습니다. examples/wasm/solar에서 `avocet build --release --target wasm32-wasip2`를 실행하세요.",
    );
  }
  showLegend();
  await Promise.all(
    engines.map((engine) => {
      const canvas = engine.canvas.transferControlToOffscreen();
      return engine.call("init", { kind: engine.key, canvas, url: WASM_URL }, [canvas]);
    }),
  );
  connectControls();
  sendView();
  await reset();
  requestAnimationFrame(tick);
  setInterval(() => showStatistics(), 250);
}

start().catch(fail);
