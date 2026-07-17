const VS = `#version 300 es
layout(location=0) in vec2 aCorner;
layout(location=1) in vec4 aRect;   // x, y, w, h in CSS px
layout(location=2) in float aSeed;  // name id -> categorical color
layout(location=3) in float aFlags;
uniform vec2 uRes;
out vec3 vColor;

vec3 hsl2rgb(vec3 hsl) {
  vec3 rgb = clamp(abs(mod(hsl.x * 6.0 + vec3(0.0, 4.0, 2.0), 6.0) - 3.0) - 1.0, 0.0, 1.0);
  return hsl.z + hsl.y * (rgb - 0.5) * (1.0 - abs(2.0 * hsl.z - 1.0));
}

void main() {
  vec2 pos = aRect.xy + aCorner * aRect.zw;
  vec2 clip = pos / uRes * 2.0 - 1.0;
  gl_Position = vec4(clip.x, -clip.y, 0.0, 1.0);

  int flags = int(aFlags + 0.5);
  // Golden-ratio hue walk keyed by interned name id: stable, well-spread.
  float hue = fract(aSeed * 0.6180339887);
  vec3 color = hsl2rgb(vec3(hue, 0.5, 0.60));
  if ((flags & 1) != 0) color = vec3(0.42, 0.44, 0.48);            // merged
  if ((flags & 8) != 0) color = mix(color, vec3(1.0, 0.8, 0.15), 0.55); // search hit
  if ((flags & 2) != 0) color = mix(color, vec3(1.0), 0.3);            // hover
  if ((flags & 4) != 0) color = mix(color, vec3(0.30, 0.64, 1.0), 0.5); // selected
  vColor = color;
}`;

const FS = `#version 300 es
precision mediump float;
in vec3 vColor;
out vec4 outColor;
void main() { outColor = vec4(vColor, 1.0); }`;

export const FLOATS_PER_INSTANCE = 6; // x, y, w, h, seed, flags

/** Instanced quad renderer: one draw call for all visible spans. */
export class QuadRenderer {
  private gl: WebGL2RenderingContext;
  private program: WebGLProgram;
  private uRes: WebGLUniformLocation;
  private vao: WebGLVertexArrayObject;
  private instanceBuf: WebGLBuffer;
  private instanceCapacity = 0;

  constructor(private canvas: HTMLCanvasElement) {
    const gl = canvas.getContext('webgl2', { antialias: false });
    if (!gl) throw new Error('WebGL2 is not available in this browser');
    this.gl = gl;

    this.program = this.link(VS, FS);
    this.uRes = gl.getUniformLocation(this.program, 'uRes')!;

    this.vao = gl.createVertexArray()!;
    gl.bindVertexArray(this.vao);

    // Static unit quad (triangle strip).
    const cornerBuf = gl.createBuffer()!;
    gl.bindBuffer(gl.ARRAY_BUFFER, cornerBuf);
    gl.bufferData(gl.ARRAY_BUFFER, new Float32Array([0, 0, 1, 0, 0, 1, 1, 1]), gl.STATIC_DRAW);
    gl.enableVertexAttribArray(0);
    gl.vertexAttribPointer(0, 2, gl.FLOAT, false, 0, 0);

    // Per-instance rect + seed + flags.
    this.instanceBuf = gl.createBuffer()!;
    gl.bindBuffer(gl.ARRAY_BUFFER, this.instanceBuf);
    const stride = FLOATS_PER_INSTANCE * 4;
    gl.enableVertexAttribArray(1);
    gl.vertexAttribPointer(1, 4, gl.FLOAT, false, stride, 0);
    gl.vertexAttribDivisor(1, 1);
    gl.enableVertexAttribArray(2);
    gl.vertexAttribPointer(2, 1, gl.FLOAT, false, stride, 16);
    gl.vertexAttribDivisor(2, 1);
    gl.enableVertexAttribArray(3);
    gl.vertexAttribPointer(3, 1, gl.FLOAT, false, stride, 20);
    gl.vertexAttribDivisor(3, 1);

    gl.bindVertexArray(null);
    gl.clearColor(0.086, 0.094, 0.114, 1.0); // matches --bg
  }

  private link(vsSrc: string, fsSrc: string): WebGLProgram {
    const gl = this.gl;
    const compile = (type: number, src: string) => {
      const sh = gl.createShader(type)!;
      gl.shaderSource(sh, src);
      gl.compileShader(sh);
      if (!gl.getShaderParameter(sh, gl.COMPILE_STATUS)) {
        throw new Error(`shader compile failed: ${gl.getShaderInfoLog(sh)}`);
      }
      return sh;
    };
    const program = gl.createProgram()!;
    gl.attachShader(program, compile(gl.VERTEX_SHADER, vsSrc));
    gl.attachShader(program, compile(gl.FRAGMENT_SHADER, fsSrc));
    gl.linkProgram(program);
    if (!gl.getProgramParameter(program, gl.LINK_STATUS)) {
      throw new Error(`program link failed: ${gl.getProgramInfoLog(program)}`);
    }
    return program;
  }

  /** Draw `count` instances from `data` (CSS-px space; uRes maps to clip). */
  draw(data: Float32Array, count: number, cssWidth: number, cssHeight: number): void {
    const gl = this.gl;
    gl.viewport(0, 0, this.canvas.width, this.canvas.height);
    gl.clear(gl.COLOR_BUFFER_BIT);
    if (count === 0) return;

    gl.useProgram(this.program);
    gl.uniform2f(this.uRes, cssWidth, cssHeight);
    gl.bindVertexArray(this.vao);
    gl.bindBuffer(gl.ARRAY_BUFFER, this.instanceBuf);
    const bytes = count * FLOATS_PER_INSTANCE;
    if (bytes > this.instanceCapacity) {
      this.instanceCapacity = Math.max(bytes * 2, 4096);
      gl.bufferData(gl.ARRAY_BUFFER, this.instanceCapacity * 4, gl.DYNAMIC_DRAW);
    }
    gl.bufferSubData(gl.ARRAY_BUFFER, 0, data, 0, bytes);
    gl.drawArraysInstanced(gl.TRIANGLE_STRIP, 0, 4, count);
    gl.bindVertexArray(null);
  }
}
