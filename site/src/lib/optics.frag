varying vec3 p, n, eye;
uniform float radius, kind, phase, pulse, time;
uniform sampler2D dial;
const vec3 copper = vec3(1.,.31,.075);
const vec3 silver = vec3(.95,.98,1.);
float glint(float x, float spread) { return exp(-abs(x)*spread); }
float spot(vec2 d, float spread) { return exp(-dot(d,d)*spread); }
float grain(vec2 s) {
  vec3 a = fract(vec3(s.xyx)*.1031);
  a += dot(a,a.yzx+33.33);
  return fract((a.x+a.y)*a.z)-.5;
}
vec3 glass(vec2 uv, float flash) {
  float r = length(uv);
  float a = atan(uv.y,uv.x);
  vec3 normal = normalize(vec3(uv*.76,sqrt(1.-min(.99,dot(uv,uv)*.58))));
  vec3 dir = refract(-eye,normal,.63);
  vec2 path = uv + dir.xy*.27;
  vec3 ray = reflect(-eye,normal);
  float d = length(path);
  float b = atan(path.y,path.x);
  float blade = fract((b+d*.95+.13*sin(time*.8))*1.59155);
  float hole = .32/cos((blade-.5)*.628);
  vec3 color = vec3(.022,.023,.027);
  float flare = .38+.62*pow(abs(cos(a+1.08)),5.);
  if (d>hole) {
    color += vec3(.08,.075,.085)*blade*blade;
    color += vec3(.24,.075,.02)*pow(1.-blade,10.)*glint(d-.38,5.);
    color += copper*(.075+.08*blade)*glint(d-.46,3.);
  }
  color += copper*glint(d-hole,30.)*(.36+flash*.36);
  color += copper*.25*glint(d-.51,12.);
  color += copper*(.36+flash*.24)*glint(d-.55,130.);
  color += copper*flare*(.36*glint(r-.74,9.)+.61*glint(r-.78,59.)+.75*glint(r-.94,18.));
  color += vec3(1.,.62,.28)*flare*(glint(r-.808,170.)+.8*glint(r-.959,150.));
  color += vec3(.26,.45,.52)*spot((ray.xy-vec2(.11,.65))*vec2(.65,2.6),6.);
  color += vec3(.12,.39,.43)*spot((uv-vec2(-.19,.60))*vec2(.9,2.),19.);
  color += vec3(.32,.65,.7)*spot(uv-vec2(-.26,.63),380.);
  color += vec3(.31,.42,.5)*spot((uv-vec2(-.58,.58))*vec2(.8,2.1),8.);
  color += vec3(.94,.94,.85)*spot((uv-vec2(-.55,.60))*vec2(.7,3.7),50.);
  color += vec3(.17,.38,.37)*glint(length(uv+eye.xy*.2)-.68,100.)*max(0.,uv.y);
  color += vec3(.31,.33,.3)*glint(length(uv+eye.xy*.28)-.83,180.)*max(0.,uv.y);
  color += copper*spot((uv-vec2(.31,-.57))*vec2(1.5,3.),4.);
  color += vec3(1.,.58,.2)*spot(uv-vec2(.39,-.59),240.);
  color += copper*spot(path,30.)*.52;
  color += vec3(1.,.8,.56)*spot(path,410.)*(.65+flash);
  color += copper*glint(path.y,220.)*glint(path.x,1.8);
  return color;
}
void main() {
  vec3 N = normalize(n);
  vec2 uv = p.xy/radius;
  float r = length(uv);
  float a = atan(uv.y,uv.x);
  float flash = glint(pulse - phase - .5,3.4);
  float noise = grain(gl_FragCoord.xy);
  vec3 color;
  if (kind == 5.) {
    color = glass(uv,flash);
  } else {
    vec3 L = normalize(vec3(-.38,.93,.32));
    float face = max(0.,dot(N,L));
    float fresnel = pow(1.-abs(N.z),3.);
    float upper = pow(max(0.,cos(a-1.32)),6.);
    float lower = pow(max(0.,cos(a+1.19)),7.);
    float reflected = abs(dot(reflect(vec3(0.,0.,-1.),N),L));
    float cut = kind==1. ? .72 : .3;
    color = vec3(.047,.047,.051) + silver*cut*(.42*face + .7*pow(face,9.));
    color += silver*cut*(fresnel*.45 + .7*pow(reflected,32.) + .43*upper);
    color += silver*glint(a-1.41,20.)*cut*.9;
    color += copper*(.13+.48*lower)*max(0.,-N.y);
    color += copper*glint(a+1.44,22.)*.45;
    float bevel = abs(dot(N,vec3(0.,0.,1.)));
    color += vec3(.34,.32,.29)*pow(bevel,45.);

    if (kind==2.) {
      float teeth = sin(a*148.);
      color *= .49+.36*teeth;
      color += silver*pow(max(0.,teeth),3.)*(.12+.3*upper);
      color *= .83 + .17*sin(p.z*125.);
    }
    if (kind==4.) {
      color *= .57 + .045*sin(r*360.);
      float printMask = texture2D(dial,uv*.5+.5).a;
      color = mix(color,vec3(.91,.88,.78),printMask);
      color += copper*spot(uv-vec2(.47,.737),1200.)*3.;
    }
    if (kind==3.) {
      float hot = .84+.6*upper+.45*lower+flash*.5;
      color = copper*hot+vec3(1.,.8,.49)*glint(r-.99,113.)*.7;
      color += vec3(1.,.54,.18)*glint(a-1.65,8.);
      color += vec3(.14,.13,.12)*sin(a*240.);
    }
    if (kind==0. || kind==1.) {
      color += copper*pow(max(0.,sin(a*3.+p.z)),10.)*(.18+.25*flash);
      color *= .87+.065*sin(p.z*360.+r*410.);
      if (r<.96) color *= .7;
    }
    color += copper*flash*.058;
    color += noise*.027;
  }
  gl_FragColor = vec4(color + noise*.027,1.);
}
