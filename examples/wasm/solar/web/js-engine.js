// The JavaScript engine: the same operations in the same order as `src/main.avo`, on one
// Float64Array for each component. The step allocates nothing.

const G = 0.00029591220828559115;
const SOFTENING = 0.000001;
const MASSIVE = 9;

const COMPONENTS = ["x", "y", "z", "vx", "vy", "vz"];

export class JsEngine {
  // Takes the initial state that the Avocet engine made, so both start from the same bits.
  reset(state) {
    this.mass = state.mass;
    for (const name of COMPONENTS) this[name] = state[name];
    this.count = state.x.length;
    this.rendered = new Float32Array(3 * this.count);
  }

  step(dt, steps) {
    const half = dt * 0.5;
    for (let k = 0; k < steps; k++) {
      this.#driftMassive(half);
      this.#stepAsteroids(dt);
      this.#kickMassive(dt);
      this.#driftMassive(half);
    }
  }

  #driftMassive(dt) {
    const { x, y, z, vx, vy, vz } = this;
    for (let i = 0; i < MASSIVE; i++) {
      x[i] = x[i] + vx[i] * dt;
      y[i] = y[i] + vy[i] * dt;
      z[i] = z[i] + vz[i] * dt;
    }
  }

  #kickMassive(dt) {
    const { mass, x, y, z, vx, vy, vz } = this;
    for (let i = 0; i < MASSIVE; i++) {
      let ax = 0;
      let ay = 0;
      let az = 0;
      for (let j = 0; j < MASSIVE; j++) {
        if (j !== i) {
          const dx = x[j] - x[i];
          const dy = y[j] - y[i];
          const dz = z[j] - z[i];
          const q = dx * dx + dy * dy + dz * dz + SOFTENING;
          const f = (G * mass[j]) / (q * Math.sqrt(q));
          ax += dx * f;
          ay += dy * f;
          az += dz * f;
        }
      }
      vx[i] = vx[i] + ax * dt;
      vy[i] = vy[i] + ay * dt;
      vz[i] = vz[i] + az * dt;
    }
  }

  // Written out like `step_asteroids` in Avocet. V8 also runs this faster than an inner loop.
  #stepAsteroids(dt) {
    const { mass, x: xs, y: ys, z: zs, vx: vxs, vy: vys, vz: vzs, count } = this;
    const half = dt * 0.5;
    const x0 = xs[0], y0 = ys[0], z0 = zs[0], m0 = G * mass[0];
    const x1 = xs[1], y1 = ys[1], z1 = zs[1], m1 = G * mass[1];
    const x2 = xs[2], y2 = ys[2], z2 = zs[2], m2 = G * mass[2];
    const x3 = xs[3], y3 = ys[3], z3 = zs[3], m3 = G * mass[3];
    const x4 = xs[4], y4 = ys[4], z4 = zs[4], m4 = G * mass[4];
    const x5 = xs[5], y5 = ys[5], z5 = zs[5], m5 = G * mass[5];
    const x6 = xs[6], y6 = ys[6], z6 = zs[6], m6 = G * mass[6];
    const x7 = xs[7], y7 = ys[7], z7 = zs[7], m7 = G * mass[7];
    const x8 = xs[8], y8 = ys[8], z8 = zs[8], m8 = G * mass[8];
    for (let i = MASSIVE; i < count; i++) {
      const vx = vxs[i];
      const vy = vys[i];
      const vz = vzs[i];
      const x = xs[i] + vx * half;
      const y = ys[i] + vy * half;
      const z = zs[i] + vz * half;
      const dx0 = x0 - x, dy0 = y0 - y, dz0 = z0 - z;
      const q0 = dx0 * dx0 + dy0 * dy0 + dz0 * dz0 + SOFTENING;
      const f0 = m0 / (q0 * Math.sqrt(q0));
      const dx1 = x1 - x, dy1 = y1 - y, dz1 = z1 - z;
      const q1 = dx1 * dx1 + dy1 * dy1 + dz1 * dz1 + SOFTENING;
      const f1 = m1 / (q1 * Math.sqrt(q1));
      const dx2 = x2 - x, dy2 = y2 - y, dz2 = z2 - z;
      const q2 = dx2 * dx2 + dy2 * dy2 + dz2 * dz2 + SOFTENING;
      const f2 = m2 / (q2 * Math.sqrt(q2));
      const dx3 = x3 - x, dy3 = y3 - y, dz3 = z3 - z;
      const q3 = dx3 * dx3 + dy3 * dy3 + dz3 * dz3 + SOFTENING;
      const f3 = m3 / (q3 * Math.sqrt(q3));
      const dx4 = x4 - x, dy4 = y4 - y, dz4 = z4 - z;
      const q4 = dx4 * dx4 + dy4 * dy4 + dz4 * dz4 + SOFTENING;
      const f4 = m4 / (q4 * Math.sqrt(q4));
      const dx5 = x5 - x, dy5 = y5 - y, dz5 = z5 - z;
      const q5 = dx5 * dx5 + dy5 * dy5 + dz5 * dz5 + SOFTENING;
      const f5 = m5 / (q5 * Math.sqrt(q5));
      const dx6 = x6 - x, dy6 = y6 - y, dz6 = z6 - z;
      const q6 = dx6 * dx6 + dy6 * dy6 + dz6 * dz6 + SOFTENING;
      const f6 = m6 / (q6 * Math.sqrt(q6));
      const dx7 = x7 - x, dy7 = y7 - y, dz7 = z7 - z;
      const q7 = dx7 * dx7 + dy7 * dy7 + dz7 * dz7 + SOFTENING;
      const f7 = m7 / (q7 * Math.sqrt(q7));
      const dx8 = x8 - x, dy8 = y8 - y, dz8 = z8 - z;
      const q8 = dx8 * dx8 + dy8 * dy8 + dz8 * dz8 + SOFTENING;
      const f8 = m8 / (q8 * Math.sqrt(q8));
      const ux = vx + (dx0 * f0 + dx1 * f1 + dx2 * f2 + dx3 * f3 + dx4 * f4 + dx5 * f5 + dx6 * f6 + dx7 * f7 + dx8 * f8) * dt;
      const uy = vy + (dy0 * f0 + dy1 * f1 + dy2 * f2 + dy3 * f3 + dy4 * f4 + dy5 * f5 + dy6 * f6 + dy7 * f7 + dy8 * f8) * dt;
      const uz = vz + (dz0 * f0 + dz1 * f1 + dz2 * f2 + dz3 * f3 + dz4 * f4 + dz5 * f5 + dz6 * f6 + dz7 * f7 + dz8 * f8) * dt;
      vxs[i] = ux;
      vys[i] = uy;
      vzs[i] = uz;
      xs[i] = x + ux * half;
      ys[i] = y + uy * half;
      zs[i] = z + uz * half;
    }
  }

  // The positions for the renderer.
  positions() {
    const { x, y, z, count, rendered } = this;
    for (let i = 0; i < count; i++) {
      rendered[3 * i] = x[i];
      rendered[3 * i + 1] = y[i];
      rendered[3 * i + 2] = z[i];
    }
    return rendered;
  }

  measure() {
    const { mass, x, y, z, vx, vy, vz, count } = this;
    let energy = 0;
    let angularMomentum = 0;
    for (let i = 0; i < MASSIVE; i++) {
      energy += 0.5 * mass[i] * (vx[i] * vx[i] + vy[i] * vy[i] + vz[i] * vz[i]);
      angularMomentum += mass[i] * (x[i] * vy[i] - y[i] * vx[i]);
      for (let j = 0; j < i; j++) {
        energy = energy - (G * mass[i] * mass[j]) / this.#distance(i, j);
      }
    }
    let asteroids = 0;
    let farthest = 0;
    for (let i = 0; i < count; i++) {
      if (i >= MASSIVE) {
        let e = 0.5 * (vx[i] * vx[i] + vy[i] * vy[i] + vz[i] * vz[i]);
        for (let j = 0; j < MASSIVE; j++) e = e - (G * mass[j]) / this.#distance(i, j);
        asteroids += e;
      }
      farthest = Math.max(farthest, x[i] * x[i] + y[i] * y[i] + z[i] * z[i]);
    }
    return {
      energy,
      angularMomentum,
      asteroidEnergy: count > MASSIVE ? asteroids / (count - MASSIVE) : 0,
      maxRadius: Math.sqrt(farthest),
    };
  }

  #distance(i, j) {
    const { x, y, z } = this;
    const dx = x[i] - x[j];
    const dy = y[i] - y[j];
    const dz = z[i] - z[j];
    return Math.sqrt(dx * dx + dy * dy + dz * dz + SOFTENING);
  }

  state() {
    const { mass, x, y, z, vx, vy, vz } = this;
    return { mass, x, y, z, vx, vy, vz };
  }

  // The typed arrays. The browser does not report the rest of the JavaScript heap of a worker.
  memory() {
    const lists = [...Object.values(this.state()), this.rendered];
    const bytes = lists.reduce((sum, list) => sum + list.byteLength, 0);
    return { state: bytes, total: bytes };
  }
}
