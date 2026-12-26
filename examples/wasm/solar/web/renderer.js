// The renderer both engines share: WebGL 2 on an OffscreenCanvas. It takes positions in AU and
// never touches the state of an engine.
//
// Display scale is not physical scale. The bodies are drawn far larger than they are, and the
// "compressed" view draws a distance r as sqrt(r) so that Mercury and the Kuiper belt fit in one
// picture. Both happen in the shaders.

const MASSIVE = 9;
const TRAIL_POINTS = 400;

// The Sun and the planets: a colour and a display size.
const BODIES = [
  [1.0, 0.8, 0.4, 0.028],
  [0.7, 0.66, 0.62, 0.0075],
  [0.93, 0.79, 0.52, 0.0115],
  [0.36, 0.62, 0.95, 0.012],
  [0.88, 0.42, 0.28, 0.0095],
  [0.85, 0.68, 0.52, 0.023],
  [0.91, 0.81, 0.58, 0.02],
  [0.55, 0.85, 0.88, 0.016],
  [0.34, 0.47, 0.92, 0.016],
];

const DISPLAY = `#version 300 es
precision highp float;
uniform mat4 viewProjection;
uniform float compressed;
vec3 display(vec3 p) {
  float r = length(p);
  return compressed > 0.5 && r > 0.0 ? p / sqrt(r) : p;
}
`;
const FRAGMENT = `#version 300 es
precision highp float;
`;

const POINTS_VERTEX = `${DISPLAY}
uniform float size;
uniform float alpha;
layout(location = 0) in vec3 position;
out vec4 tint;
void main() {
  gl_Position = viewProjection * vec4(display(position), 1.0);
  gl_PointSize = size;
  float outer = smoothstep(10.0, 30.0, length(position));
  tint = vec4(mix(vec3(0.86, 0.76, 0.62), vec3(0.5, 0.68, 0.95), outer), min(alpha * (1.0 + 2.0 * outer), 0.85));
}`;
const POINTS_FRAGMENT = `${FRAGMENT}
in vec4 tint;
out vec4 color;
void main() { color = vec4(tint.rgb * tint.a, tint.a); }`;

const TRAIL_VERTEX = `${DISPLAY}
uniform vec3 tone;
uniform float length_;
layout(location = 0) in vec3 position;
out vec4 tint;
void main() {
  gl_Position = viewProjection * vec4(display(position), 1.0);
  tint = vec4(tone, 0.1 + 0.6 * float(gl_VertexID) / length_);
}`;

const SPHERE_VERTEX = `${DISPLAY}
uniform vec3 eye;
layout(location = 0) in vec3 corner;
layout(location = 1) in vec3 center;
layout(location = 2) in vec4 body;
out vec3 normal;
out vec3 toSun;
out vec3 tone;
flat out float isSun;
void main() {
  vec3 at = display(center);
  float radius = body.w * pow(distance(eye, at), 0.6) * 2.4;
  gl_Position = viewProjection * vec4(at + corner * radius, 1.0);
  normal = corner;
  tone = body.rgb;
  isSun = gl_InstanceID == 0 ? 1.0 : 0.0;
  toSun = -at;
}`;
const SPHERE_FRAGMENT = `${FRAGMENT}
in vec3 normal;
in vec3 toSun;
in vec3 tone;
flat in float isSun;
out vec4 color;
void main() {
  float light = isSun > 0.5 ? 1.0 : 0.32 + 0.8 * max(dot(normalize(normal), normalize(toSun)), 0.0);
  color = vec4(tone * light, 1.0);
}`;

const GLOW_VERTEX = `${DISPLAY}
uniform float size;
layout(location = 0) in vec3 position;
void main() {
  gl_Position = viewProjection * vec4(display(position), 1.0);
  gl_PointSize = size;
}`;
const GLOW_FRAGMENT = `${FRAGMENT}
out vec4 color;
void main() {
  float r = length(gl_PointCoord - 0.5) * 2.0;
  color = vec4(vec3(1.0, 0.7, 0.3) * 0.55 * pow(max(1.0 - r, 0.0), 2.5), 0.0);
}`;

export class Renderer {
  constructor(canvas) {
    this.canvas = canvas;
    const gl = canvas.getContext("webgl2", { antialias: true, alpha: false });
    if (!gl) throw new Error("WebGL 2를 사용할 수 없습니다.");
    this.gl = gl;
    this.points = program(gl, POINTS_VERTEX, POINTS_FRAGMENT);
    this.trail = program(gl, TRAIL_VERTEX, POINTS_FRAGMENT);
    this.sphere = program(gl, SPHERE_VERTEX, SPHERE_FRAGMENT);
    this.glow = program(gl, GLOW_VERTEX, GLOW_FRAGMENT);

    this.positions = gl.createBuffer();
    this.pointsArray = this.#array([[0, this.positions, 3, 0]]);

    const mesh = sphereMesh(24, 16);
    this.meshSize = mesh.length / 3;
    this.sphereArray = this.#array([
      [0, this.#buffer(mesh), 3, 0],
      [1, this.positions, 3, 1],
      [2, this.#buffer(new Float32Array(BODIES.flat())), 4, 1],
    ]);

    this.trailData = new Float32Array(3 * (TRAIL_POINTS + 1));
    this.trailBuffer = this.#buffer(this.trailData);
    this.trailArray = this.#array([[0, this.trailBuffer, 3, 0]]);
    gl.clearColor(0.02, 0.027, 0.043, 1);
  }

  // Starts a new simulation of `count` bodies at `positions`.
  reset(positions, dt) {
    const gl = this.gl;
    this.count = positions.length / 3;
    gl.bindBuffer(gl.ARRAY_BUFFER, this.positions);
    gl.bufferData(gl.ARRAY_BUFFER, positions, gl.DYNAMIC_DRAW);
    // A trail covers about one orbit: Kepler's third law gives the period in days.
    this.trails = BODIES.slice(1).map((_, i) => {
      const [x, y, z] = positions.subarray(3 * (i + 1), 3 * (i + 2));
      const period = 365.25 * Math.hypot(x, y, z) ** 1.5;
      const every = Math.max(1, Math.round(period / TRAIL_POINTS / dt));
      return { points: new Float32Array(3 * TRAIL_POINTS), length: 0, every, next: 0 };
    });
    this.#extendTrails(positions, 0);
  }

  // Takes the positions after `step` steps.
  update(positions, step) {
    const gl = this.gl;
    gl.bindBuffer(gl.ARRAY_BUFFER, this.positions);
    gl.bufferSubData(gl.ARRAY_BUFFER, 0, positions);
    this.#extendTrails(positions, step);
  }

  #extendTrails(positions, step) {
    this.massive = positions.slice(0, 3 * MASSIVE);
    this.trails.forEach((trail, i) => {
      if (step < trail.next) return;
      trail.next = step + trail.every;
      if (trail.length === TRAIL_POINTS) {
        trail.points.copyWithin(0, 3);
        trail.length -= 1;
      }
      trail.points.set(this.massive.subarray(3 * (i + 1), 3 * (i + 2)), 3 * trail.length);
      trail.length += 1;
    });
  }

  draw(view) {
    const { gl, canvas } = this;
    if (canvas.width !== view.width || canvas.height !== view.height) {
      canvas.width = view.width;
      canvas.height = view.height;
    }
    const { eye, matrix } = camera(view);
    gl.viewport(0, 0, canvas.width, canvas.height);
    gl.clear(gl.COLOR_BUFFER_BIT | gl.DEPTH_BUFFER_BIT);
    const use = (shader) => {
      gl.useProgram(shader);
      gl.uniformMatrix4fv(gl.getUniformLocation(shader, "viewProjection"), false, matrix);
      gl.uniform1f(gl.getUniformLocation(shader, "compressed"), view.compressed ? 1 : 0);
      return (name) => gl.getUniformLocation(shader, name);
    };

    // The spheres write depth first, then everything transparent is added on top of them.
    gl.enable(gl.DEPTH_TEST);
    gl.disable(gl.BLEND);
    let at = use(this.sphere);
    gl.uniform3fv(at("eye"), eye);
    gl.bindVertexArray(this.sphereArray);
    gl.drawArraysInstanced(gl.TRIANGLES, 0, this.meshSize, MASSIVE);

    gl.depthMask(false);
    gl.enable(gl.BLEND);
    gl.blendFunc(gl.ONE, gl.ONE_MINUS_SRC_ALPHA);
    at = use(this.points);
    gl.uniform1f(at("size"), (this.count > 20000 ? 1 : 2) * view.pixelRatio);
    gl.uniform1f(at("alpha"), Math.min(0.85, Math.max(0.06, 32 / Math.sqrt(this.count))));
    gl.bindVertexArray(this.pointsArray);
    gl.drawArrays(gl.POINTS, MASSIVE, this.count - MASSIVE);

    if (view.trails) this.#drawTrails(use(this.trail));

    at = use(this.glow);
    gl.uniform1f(at("size"), 0.22 * canvas.height);
    gl.bindVertexArray(this.pointsArray);
    gl.drawArrays(gl.POINTS, 0, 1);
    gl.depthMask(true);
  }

  #drawTrails(at) {
    const gl = this.gl;
    gl.bindVertexArray(this.trailArray);
    gl.bindBuffer(gl.ARRAY_BUFFER, this.trailBuffer);
    this.trails.forEach((trail, i) => {
      const end = 3 * trail.length;
      this.trailData.set(trail.points.subarray(0, end));
      this.trailData.set(this.massive.subarray(3 * (i + 1), 3 * (i + 2)), end);
      gl.bufferSubData(gl.ARRAY_BUFFER, 0, this.trailData, 0, end + 3);
      gl.uniform3fv(at("tone"), BODIES[i + 1].slice(0, 3));
      gl.uniform1f(at("length_"), trail.length);
      gl.drawArrays(gl.LINE_STRIP, 0, trail.length + 1);
    });
  }

  #buffer(data) {
    const gl = this.gl;
    const buffer = gl.createBuffer();
    gl.bindBuffer(gl.ARRAY_BUFFER, buffer);
    gl.bufferData(gl.ARRAY_BUFFER, data, gl.DYNAMIC_DRAW);
    return buffer;
  }

  #array(attributes) {
    const gl = this.gl;
    const array = gl.createVertexArray();
    gl.bindVertexArray(array);
    for (const [location, buffer, size, divisor] of attributes) {
      gl.bindBuffer(gl.ARRAY_BUFFER, buffer);
      gl.enableVertexAttribArray(location);
      gl.vertexAttribPointer(location, size, gl.FLOAT, false, 0, 0);
      gl.vertexAttribDivisor(location, divisor);
    }
    return array;
  }
}

function program(gl, vertex, fragment) {
  const result = gl.createProgram();
  for (const [type, source] of [
    [gl.VERTEX_SHADER, vertex],
    [gl.FRAGMENT_SHADER, fragment],
  ]) {
    const shader = gl.createShader(type);
    gl.shaderSource(shader, source);
    gl.compileShader(shader);
    if (!gl.getShaderParameter(shader, gl.COMPILE_STATUS)) {
      throw new Error(gl.getShaderInfoLog(shader));
    }
    gl.attachShader(result, shader);
  }
  gl.linkProgram(result);
  if (!gl.getProgramParameter(result, gl.LINK_STATUS)) {
    throw new Error(gl.getProgramInfoLog(result));
  }
  return result;
}

function sphereMesh(columns, rows) {
  const point = (column, row) => {
    const [a, b] = [(2 * Math.PI * column) / columns, (Math.PI * row) / rows];
    return [Math.sin(b) * Math.cos(a), Math.sin(b) * Math.sin(a), Math.cos(b)];
  };
  const mesh = [];
  for (let r = 0; r < rows; r++) {
    for (let c = 0; c < columns; c++) {
      const [p, q, s, t] = [point(c, r), point(c + 1, r), point(c, r + 1), point(c + 1, r + 1)];
      mesh.push(...p, ...s, ...q, ...q, ...s, ...t);
    }
  }
  return new Float32Array(mesh);
}

// A camera that looks at the origin, with z up. The matrix is column-major.
function camera({ yaw, pitch, distance, width, height }) {
  const [cy, sy, cp, sp] = [Math.cos(yaw), Math.sin(yaw), Math.cos(pitch), Math.sin(pitch)];
  const back = [cp * cy, cp * sy, sp];
  const right = [-sy, cy, 0];
  const up = [-sp * cy, -sp * sy, cp];
  const f = 1 / Math.tan(Math.PI / 8);
  const [near, far] = [distance / 100, distance * 10 + 200];
  // The narrower side of the panel decides the field of view.
  const aspect = width / height;
  const [fx, fy] = aspect >= 1 ? [f / aspect, f] : [f, f * aspect];
  const [a, b] = [(near + far) / (near - far), (2 * near * far) / (near - far)];
  const matrix = new Float32Array(16);
  for (let i = 0; i < 3; i++) {
    matrix[4 * i] = fx * right[i];
    matrix[4 * i + 1] = fy * up[i];
    matrix[4 * i + 2] = a * back[i];
    matrix[4 * i + 3] = -back[i];
  }
  matrix[14] = b - a * distance;
  matrix[15] = distance;
  return { eye: back.map((v) => v * distance), matrix };
}
