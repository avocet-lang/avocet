// Timing statistics of one engine. Every sample is the time for a step in milliseconds.

export function percentile(sorted, share) {
  if (sorted.length === 0) return NaN;
  return sorted[Math.min(sorted.length - 1, Math.ceil(share * sorted.length) - 1)];
}

// `samples` are `{ ms, steps }`: a batch of steps and its time. The mean counts each step.
export function summarize(samples, count) {
  const sorted = samples.map(({ ms, steps }) => ms / steps).sort((a, b) => a - b);
  const steps = samples.reduce((sum, sample) => sum + sample.steps, 0);
  const mean = samples.reduce((sum, sample) => sum + sample.ms, 0) / steps;
  return {
    samples: samples.length,
    steps,
    meanMs: mean,
    medianMs: percentile(sorted, 0.5),
    p95Ms: percentile(sorted, 0.95),
    p99Ms: percentile(sorted, 0.99),
    stepsPerSecond: 1000 / mean,
    bodiesPerSecond: (1000 / mean) * count,
  };
}

const KEPT = 6000; // samples, 100 seconds at 60 frames a second

// The samples of the running simulation, and the frame rate.
export class LiveStatistics {
  constructor() {
    this.clear();
  }

  clear() {
    this.samples = [];
    this.recent = [];
    this.frames = [];
  }

  add({ steps, physicsMs }, now) {
    this.frames.push(now);
    if (steps === 0) return;
    const sample = { ms: physicsMs, steps };
    this.samples.push(sample);
    this.recent.push(sample);
    if (this.samples.length > KEPT) this.samples.shift();
  }

  fps(now) {
    this.frames = this.frames.filter((time) => time > now - 1000);
    return this.frames.length;
  }

  // The mean time for a step since the last call, or null.
  takeRecent() {
    const { ms, steps } = this.recent.reduce(
      (sum, sample) => ({ ms: sum.ms + sample.ms, steps: sum.steps + sample.steps }),
      { ms: 0, steps: 0 },
    );
    this.recent = [];
    return steps > 0 ? ms / steps : null;
  }
}
