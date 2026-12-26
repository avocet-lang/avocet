// The time for a step of both engines over the last minute, as lines on one axis.

const WINDOW = 60; // seconds
const MARGIN = { left: 46, right: 88, top: 12, bottom: 24 };

export class Chart {
  // `series` is a list of `{ key, name, color }`. A point is `{ t, [key]: ms or null }`.
  constructor(canvas, tooltip, series) {
    Object.assign(this, { canvas, tooltip, series, points: [], hover: null });
    canvas.addEventListener("pointermove", (event) => {
      this.hover = event.offsetX;
      this.draw();
    });
    canvas.addEventListener("pointerleave", () => {
      this.hover = null;
      this.draw();
    });
    new ResizeObserver(() => this.draw()).observe(canvas);
  }

  clear() {
    this.points = [];
    this.draw();
  }

  add(point) {
    this.points.push(point);
    while (this.points[0].t < point.t - WINDOW) this.points.shift();
    this.draw();
  }

  draw() {
    const { canvas, series, points } = this;
    const [width, height, ratio] = [canvas.clientWidth, canvas.clientHeight, devicePixelRatio];
    canvas.width = width * ratio;
    canvas.height = height * ratio;
    const g = canvas.getContext("2d");
    g.scale(ratio, ratio);
    g.font = "11px system-ui, sans-serif";
    const style = getComputedStyle(canvas);
    const [ink, grid] = [style.getPropertyValue("--muted"), style.getPropertyValue("--grid")];

    const right = width - MARGIN.right;
    const bottom = height - MARGIN.bottom;
    const end = points.at(-1)?.t ?? 0;
    const values = points.flatMap((point) => series.map(({ key }) => point[key] ?? 0));
    const step = niceStep(Math.max(...values, 0.001) / 3);
    const top = step * Math.ceil((Math.max(...values, 0.001) * 1.05) / step);
    const x = (t) => MARGIN.left + ((t - end + WINDOW) / WINDOW) * (right - MARGIN.left);
    const y = (ms) => bottom - (ms / top) * (bottom - MARGIN.top);

    g.lineWidth = 1;
    g.strokeStyle = grid;
    g.fillStyle = ink;
    g.textBaseline = "middle";
    for (let ms = 0; ms <= top * 1.001; ms += step) {
      const line = Math.round(y(ms)) + 0.5;
      g.beginPath();
      g.moveTo(MARGIN.left, line);
      g.lineTo(right, line);
      g.stroke();
      g.textAlign = "right";
      g.fillText(String(Number(ms.toPrecision(3))), MARGIN.left - 8, line);
    }
    g.textAlign = "center";
    for (let ago = 60; ago >= 0; ago -= 15) {
      g.fillText(ago === 0 ? "지금" : `${ago}초 전`, x(end - ago), height - 9);
    }

    g.lineWidth = 2;
    g.lineJoin = "round";
    const labels = [];
    for (const { key, name, color } of series) {
      g.strokeStyle = color;
      g.beginPath();
      let pen = false;
      for (const point of points) {
        if (point[key] === null) continue; // no step ended in this quarter second
        if (pen) g.lineTo(x(point.t), y(point[key]));
        else g.moveTo(x(point.t), y(point[key]));
        pen = true;
      }
      g.stroke();
      const last = points.findLast((point) => point[key] !== null);
      if (last) labels.push({ name, color, x: x(last.t), y: y(last[key]) });
    }
    // The names at the ends of the lines, kept apart when the lines meet.
    labels.sort((a, b) => a.y - b.y);
    if (labels.length === 2 && labels[1].y - labels[0].y < 14) {
      const middle = Math.min(bottom - 7, Math.max(MARGIN.top + 7, (labels[0].y + labels[1].y) / 2));
      [labels[0].labelY, labels[1].labelY] = [middle - 7, middle + 7];
    }
    g.textAlign = "left";
    for (const label of labels) {
      g.fillStyle = label.color;
      g.beginPath();
      g.arc(label.x, label.y, 4, 0, 2 * Math.PI);
      g.fill();
      g.fillStyle = ink;
      g.fillText(label.name, Math.max(...labels.map((l) => l.x)) + 10, label.labelY ?? label.y);
    }
    this.#drawHover(g, x, { top: MARGIN.top, bottom, right, ink });
  }

  #drawHover(g, x, { top, bottom, right, ink }) {
    const { hover, points, series, tooltip } = this;
    tooltip.hidden = hover === null || points.length === 0;
    if (tooltip.hidden) return;
    const distance = (point) => Math.abs(x(point.t) - hover);
    const point = points.reduce((best, next) => (distance(next) < distance(best) ? next : best));
    const at = Math.round(x(point.t)) + 0.5;
    g.strokeStyle = ink;
    g.lineWidth = 1;
    g.beginPath();
    g.moveTo(at, top);
    g.lineTo(at, bottom);
    g.stroke();
    tooltip.replaceChildren(
      ...series.map(({ key, name, color }) => {
        const row = document.createElement("div");
        const swatch = document.createElement("i");
        swatch.style.background = color;
        const value = point[key] === null ? "–" : `${point[key].toPrecision(3)} ms`;
        row.append(swatch, `${name} ${value}`);
        return row;
      }),
    );
    const leftSide = at > right - 150;
    tooltip.style.left = `${leftSide ? at - 12 : at + 12}px`;
    tooltip.style.transform = leftSide ? "translateX(-100%)" : "none";
  }
}

function niceStep(raw) {
  const power = 10 ** Math.floor(Math.log10(raw));
  return power * [1, 2, 5, 10].find((factor) => factor * power >= raw);
}
