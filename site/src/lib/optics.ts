import {
  CanvasTexture, Color, Group, LatheGeometry, Mesh, OrthographicCamera,
  PlaneGeometry, Scene, ShaderMaterial, Vector2, WebGLRenderer,
} from "three";
import metal from "./optics.frag?raw";

function engravings() {
  const face = document.createElement("canvas");
  face.width = face.height = 1536;
  const ctx = face.getContext("2d")!;
  ctx.translate(768, 768);
  ctx.fillStyle = "#fff";
  ctx.textAlign = "center";
  ctx.font = "600 45px sans-serif";
  function label(text: string, center: number, step: number) {
    ctx.save();
    ctx.rotate(center - step * (text.length - 1) / 2);
    for (const letter of text) {
      ctx.fillText(letter, 0, -661);
      ctx.rotate(step);
    }
    ctx.restore();
  }
  label("R U S T A R R R", -.28, .05);
  label("C I N E   O P T I C S", Math.PI - .28, .042);
  label("1 : 1.4", 1.33, .053);
  label("35 mm", -1.85, .062);
  for (let i = 0; i < 240; i++) {
    ctx.fillRect(-1, -735, i % 10 === 0 ? 4 : 2, i % 10 === 0 ? 27 : 10);
    ctx.rotate(Math.PI / 120);
  }
  return new CanvasTexture(face);
}

export function createLens(canvas: HTMLCanvasElement, context: WebGL2RenderingContext) {
  const renderer = new WebGLRenderer({ canvas, context, alpha: true, antialias: true });
  const scene = new Scene();
  const camera = new OrthographicCamera(-4.35, 4.35, 3.19, -3.19, .1, 40);
  camera.position.z = 12;
  const body = new Group();
  scene.add(body);
  const dial = engravings();
  const pulse = { value: 0 };
  const time = { value: 0 };
  const parts: Mesh<LatheGeometry, ShaderMaterial>[] = [];

  function part(profile: number[][], kind: number, radius: number, phase: number) {
    const geometry = new LatheGeometry(profile.map(([r, z]) => new Vector2(r, z)), 192);
    geometry.rotateX(Math.PI / 2);
    const material = new ShaderMaterial({
      uniforms: {
        dial: { value: dial }, pulse, time,
        kind: { value: kind }, radius: { value: radius }, phase: { value: phase },
      },
      vertexShader: `
        varying vec3 p, n, eye;
        void main() {
          p = position;
          n = normalMatrix * normal;
          eye = vec3(0.,0.,1.) * normalMatrix;
          gl_Position = projectionMatrix * modelViewMatrix * vec4(position,1.);
        }`,
      fragmentShader: metal,
    });
    const mesh = new Mesh(geometry, material);
    body.add(mesh);
    parts.push(mesh);
  }

  function ring(z: number, r: number, hole: number, depth: number, kind: number, phase: number) {
    const b = Math.min(.035, depth * .31, (r - hole) * .3);
    const back = z - depth;
    part([
      [r, back+b], [r, z-b], [r-b, z], [r-2*b, z], [hole+2*b, z],
      [hole+b, z], [hole, z-b], [hole, back+b], [hole+b, back], [r-b, back], [r, back+b],
    ], kind, r, phase);
  }

  function glass(z: number, r: number, phase: number) {
    const cap = Array.from({length: 40}, (_, i) => {
      const t = 1 - i / 39;
      return [t * r, z + .38 * (1 - t*t)];
    });
    part(cap, 5, r, phase);
  }

  ring(2.32, 2.11, 1.67, .16, 4, 3);
  ring(2.35, 2.13, 2.053, .14, 0, 3);
  ring(2.33, 1.7, 1.65, .14, 1, 3);
  ring(2.19, 2.1, 1.58, .48, 2, 3);
  ring(2.19, 1.65, 1.46, .25, 0, 3);
  ring(2.09, 1.49, 1.44, .09, 3, 3);
  glass(1.93, 1.47, 3);
  ring(1.72, 2.095, 1.5, .08, 1, 3);
  ring(1.63, 2.04, 1.48, .13, 0, 3);
  ring(1.49, 2.03, 1.5, .065, 3, 3);
  ring(1.43, 2.05, 1.48, .15, 0, 3);

  ring(.89, 1.98, 1.73, .12, 1, 2);
  ring(.75, 1.96, 1.6, .09, 3, 2);
  ring(.62, 1.92, 1.52, .25, 0, 2);
  glass(.48, 1.72, 2);
  ring(.36, 1.95, 1.68, .08, 1, 2);

  ring(-.24, 1.82, 1.53, .09, 3, 1);
  glass(-.52, 1.63, 1);
  ring(-.38, 1.84, 1.61, .17, 1, 1);
  ring(-.56, 1.87, 1.6, .28, 2, 1);
  ring(-.85, 1.84, 1.52, .11, 0, 1);

  ring(-1.46, 1.78, 1.39, .12, 1, 0);
  ring(-1.61, 1.75, 1.33, .06, 3, 0);
  ring(-1.69, 1.8, 1.37, .15, 0, 0);
  ring(-1.85, 1.75, 1.1, .39, 2, 0);
  glass(-1.68, 1.42, 0);
  ring(-2.25, 1.73, 1.12, .1, 1, 0);
  ring(-2.38, 1.57, 1.15, .21, 0, 0);

  const rays = new Mesh(new PlaneGeometry(8.7, 6.38), new ShaderMaterial({
    transparent: true, depthWrite: false,
    uniforms: { time, pulse, tint: { value: new Color(1, .34, .082) } },
    vertexShader: `
      varying vec2 q;
      void main(){
        q = position.xy;
        gl_Position = projectionMatrix * modelViewMatrix * vec4(position,1.);
      }`,
    fragmentShader: `
      varying vec2 q;
      uniform float time, pulse;
      uniform vec3 tint;
      void main(){
        float x = dot(q, vec2(.94,.342));
        float y = dot(q, vec2(-.342,.94));
        float u = abs(x);
        float spread = .06 + max(0.,u - 1.7) * .34;
        float edge = smoothstep(0.,.26,1.-abs(q.x)/4.35) * smoothstep(0.,.3,1.-abs(q.y)/3.19);
        float v = y/spread;
        float w = sin(v * 12. + .5*sin(6.*x + time));
        float beam = exp(-abs(v)*1.6)*(.3 + .25*w*w);
        float streak = .0;
        for(int i=-4; i<=4; i++) {
          float k = float(i);
          float f = y - k*(.046 + .20*smoothstep(1.6,4.6,u));
          float flash = pow(max(0.,cos(x*2.+time*2.1+k*1.7)),16.);
          streak += (.35 + flash)*exp(-abs(f)*130.);
        }
        float traveling = exp(-pow(abs(x-(2.1-1.4*pulse)),2.)*5.);
        vec3 col = tint*(streak+beam + 1.4*exp(-abs(y)*37.) + traveling*exp(-abs(y)*3.));
        col += vec3(.82,.55,.28)*exp(-abs(y)*200.);
        col += tint*exp(-abs(y)*.95 - abs(x)*.13)*.22;
        vec2 dust = q*vec2(13.,9.);
        dust.y -= time*.12;
        vec2 cell = floor(dust);
        vec3 seed = fract(vec3(cell.xyx)*vec3(.1031,.1030,.0973));
        seed += dot(seed,seed.yzx+33.33);
        vec3 spark = fract((seed.xxy+seed.yxx)*seed.zyx);
        float grain = length((fract(dust)-.8*spark.xy-.1)*vec2(.7,1.));
        col += vec3(1.,.69,.43)*exp(-grain*20.)*pow(spark.z,4.)*(.42+exp(-abs(y)*2.));
        float alpha = clamp(max(col.r,max(col.g,col.b)),.001,1.);
        gl_FragColor=vec4(col/alpha,edge*alpha);
      }`,
  }));
  rays.position.z = -5;
  scene.add(rays);

  let yaw = 0, pitch = 0;
  const resize = () => {
    const width = Math.min(1650, canvas.clientWidth * Math.min(devicePixelRatio, 2));
    if (canvas.width === Math.floor(width)) return;
    renderer.setSize(width, width * 11/15, false);
    renderer.render(scene, camera);
  };
  const observer = new ResizeObserver(resize);
  observer.observe(canvas);

  return {
    draw(seconds: number, x: number, y: number) {
      time.value = seconds;
      pulse.value = (seconds / 2.1) % 4;
      yaw += (x - yaw) * .065;
      pitch += (y - pitch) * .065;
      body.rotation.set(.025 + .12*pitch, -.865 + .15*yaw + Math.sin(seconds*.46)*.034, .35 + .035*yaw, "ZXY");
      for (const mesh of parts) {
        const index = mesh.material.uniforms.phase.value;
        mesh.position.z = (index - 1.5) * (.048*Math.sin(seconds*.83) + .07*yaw);
      }
      renderer.render(scene, camera);
      return Math.floor(pulse.value);
    },
    dispose() {
      observer.disconnect();
      for (const mesh of [...parts, rays]) {
        mesh.geometry.dispose();
        mesh.material.dispose();
      }
      dial.dispose();
      renderer.dispose();
    },
  };
}
