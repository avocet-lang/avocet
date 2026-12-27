// Runs one engine with its own canvas. Both engines use this file, each in its own worker, so a
// slow engine cannot take time from the other one.

import { JsEngine } from "./js-engine.js";
import { Renderer } from "./renderer.js";
import { WasmEngine } from "./wasm-engine.js";

// The longest time for physics in one frame, in milliseconds. One step always runs.
const FRAME_BUDGET = 12;

let engine;
let renderer;
let view;
let dt = 0;
let run = 0; // counts the simulations; a message about an earlier one is ignored
let done = 0; // the steps of this simulation
let goal = 0;
let cost = 0; // an estimate of the time for a step, to choose the size of a batch
let live = false; // false while a benchmark runs: nothing is drawn
let dirty = false;

const commands = {
  async init({ kind, canvas, url }) {
    renderer = new Renderer(canvas);
    engine = kind === "avocet" ? await WasmEngine.load(url) : new JsEngine();
    requestAnimationFrame(frame);
  },

  // Starts a new simulation. Avocet makes the initial state, and JavaScript gets a copy of it.
  reset(message) {
    live = false;
    ({ dt, run } = message);
    const start = performance.now();
    engine.reset(message.initial ?? message.count);
    const setupMs = performance.now() - start;
    done = goal = cost = 0;
    renderer.reset(engine.positions(), dt);
    live = dirty = message.live;
    if (message.initial) return { setupMs, memory: engine.memory() };
    const initial = Object.fromEntries(
      Object.entries(engine.state()).map(([name, values]) => [name, values.slice()]),
    );
    const buffers = Object.values(initial).map((values) => values.buffer);
    return { result: { setupMs, memory: engine.memory(), initial }, transfer: buffers };
  },

  goal(message) {
    if (message.run === run) goal = Math.max(goal, message.step);
  },

  view(message) {
    view = message.view;
    dirty = true;
  },

  // What the two engines must agree on after the same number of steps.
  check() {
    return { step: done, digest: digest(engine.state()), statistics: engine.measure() };
  },

  // Runs `samples` batches of `batch` steps without drawing, and returns the time of each batch.
  // With `atLeastMs`, runs batches until that time has passed.
  bench({ batch, samples = 1, atLeastMs = 0 }) {
    const times = [];
    const start = performance.now();
    while (times.length < samples || performance.now() - start < atLeastMs) {
      times.push(advance(batch));
    }
    return { times };
  },

  // The time to convert the state to the positions for the renderer, in milliseconds.
  convert({ samples }) {
    const times = [];
    for (let i = 0; i < samples; i++) {
      const start = performance.now();
      engine.positions();
      times.push(performance.now() - start);
    }
    return { times, memory: engine.memory() };
  },
};

self.onmessage = async ({ data }) => {
  try {
    const answer = await commands[data.type](data);
    if (data.id === undefined) return;
    const { result, transfer } = answer?.transfer ? answer : { result: answer, transfer: [] };
    postMessage({ type: "answer", id: data.id, result }, transfer);
  } catch (error) {
    fail(error, data.id);
  }
};

function fail(error, id) {
  live = false;
  postMessage({ type: "error", id, message: String(error?.message ?? error) });
}

// Runs `steps` steps in one call to the engine and returns the time. Only this is physics time.
function advance(steps) {
  const start = performance.now();
  engine.step(dt, steps);
  const time = performance.now() - start;
  done += steps;
  return time;
}

function frame() {
  requestAnimationFrame(frame);
  if (!live || !view) return;
  try {
    let steps = 0;
    let physicsMs = 0;
    while (done < goal && (steps === 0 || physicsMs + cost <= FRAME_BUDGET)) {
      const room = cost > 0 ? Math.floor((FRAME_BUDGET - physicsMs) / cost) : 1;
      const batch = Math.min(goal - done, Math.max(1, room));
      physicsMs += advance(batch);
      steps += batch;
      cost = physicsMs / steps;
    }
    if (steps === 0 && !dirty) return;
    if (steps > 0) renderer.update(engine.positions(), done);
    renderer.draw(view);
    dirty = false;
    postMessage({ type: "frame", run, step: done, steps, physicsMs });
  } catch (error) {
    fail(error);
  }
}

// A hash of every bit of the state, 32 bits at a time.
function digest(state) {
  let [a, b] = [0x811c9dc5, 0x9e3779b9];
  for (const values of Object.values(state)) {
    const words = new Uint32Array(values.buffer, values.byteOffset, 2 * values.length);
    for (let i = 0; i < words.length; i++) {
      a = Math.imul(a ^ words[i], 0x01000193);
      b = Math.imul((b << 13) | (b >>> 19), 5) ^ words[i];
    }
  }
  return [a, b].map((half) => (half >>> 0).toString(16).padStart(8, "0")).join("");
}
