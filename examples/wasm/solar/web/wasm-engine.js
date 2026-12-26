// The Avocet engine: `src/main.avo` compiled to WebAssembly. This file only calls its exports and
// reads its memory. No physics happens here.
//
// The exports and offsets are those of `solar.wasm`, the core module. They are an internal layout
// of the compiler, not a stable interface: a `World` record holds one 8-byte field after another,
// a list field is a pointer to `{ length: i64 @0, elements: i32 @12 }`, and a `mut World`
// parameter takes the address of a cell that holds the pointer to the record.

const FIELDS = ["count", "steps", "energy", "angularMomentum", "asteroidEnergy", "maxRadius"];
const LISTS = ["mass", "x", "y", "z", "vx", "vy", "vz", "positions"];
const offsetOf = (list) => 8 * (FIELDS.length + LISTS.indexOf(list));

export class WasmEngine {
  static async load(url) {
    const response = await fetch(url);
    if (!response.ok) throw new Error(`${url}: HTTP ${response.status}`);
    // The module imports only the output function of `println`, which the engine never calls.
    const imports = { wasi_snapshot_preview1: { fd_write: () => 0 } };
    const { instance } = await WebAssembly.instantiate(await response.arrayBuffer(), imports);
    return new WasmEngine(instance.exports);
  }

  constructor(exports) {
    this.exports = exports;
    this.world = 0;
  }

  // Makes the initial state for `count` bodies in Avocet.
  reset(count) {
    if (this.world === 0) {
      this.world = this.exports.cabi_realloc(0, 0, 8, 8);
      const record = this.exports.create(BigInt(count));
      this.#data().setUint32(this.world, record, true);
    } else {
      this.exports.reset(this.world, BigInt(count));
    }
  }

  step(dt, steps) {
    this.exports.step(this.world, dt, BigInt(steps));
  }

  // The positions for the renderer: a view on the WASM memory, valid until the next call.
  positions() {
    this.exports.write_positions(this.world);
    return this.#list("positions", Float32Array);
  }

  measure() {
    this.exports.measure(this.world);
    const [data, record] = [this.#data(), this.#record()];
    const field = (name) => data.getFloat64(record + 8 * FIELDS.indexOf(name), true);
    return {
      energy: field("energy"),
      angularMomentum: field("angularMomentum"),
      asteroidEnergy: field("asteroidEnergy"),
      maxRadius: field("maxRadius"),
    };
  }

  // Views on the state in the WASM memory, valid until the next call.
  state() {
    const names = LISTS.filter((name) => name !== "positions");
    return Object.fromEntries(names.map((name) => [name, this.#list(name, Float64Array)]));
  }

  // `state` is what the bodies need. `total` is the whole linear memory, which never shrinks.
  memory() {
    const lists = [...Object.values(this.state()), this.#list("positions", Float32Array)];
    return {
      state: lists.reduce((sum, list) => sum + list.byteLength, 0),
      total: this.exports.memory.buffer.byteLength,
    };
  }

  // The buffer is replaced when the memory grows, so no view on it is kept.
  #data() {
    return new DataView(this.exports.memory.buffer);
  }

  // A `mut` call can move the record, so its address is read again each time.
  #record() {
    return this.#data().getUint32(this.world, true);
  }

  #list(name, Type) {
    const data = this.#data();
    const list = data.getUint32(this.#record() + offsetOf(name), true);
    const length = Number(data.getBigInt64(list, true));
    return new Type(data.buffer, data.getUint32(list + 12, true), length);
  }
}
