// The bay, drawn by the graphics card: one picture from 3 a.m. to the morning, with water and clouds that move.
// `Bay` draws it into a canvas. Without WebGL the canvas stays empty and the still behind it is seen.
{
  const FRAGMENT = `
precision highp float;
uniform vec2 R; uniform float T, pan, seed, water, lamp, starry, cloudy, sunny, moony, px;
uniform vec3 top, mid, low, deep, land, sunCol, cloudCol; uniform vec2 sun, moon, par; uniform vec3 boat; uniform float aurora; uniform vec4 word; uniform sampler2D letters; uniform sampler2D waves; uniform float stirred;
const float H = .365;
float hash(vec2 p){ p = fract(p * vec2(123.34, 456.21)); p += dot(p, p + 45.32); return fract(p.x * p.y); }
float noise(vec2 p){ vec2 i = floor(p), f = fract(p); f = f * f * (3. - 2. * f);
  return mix(mix(hash(i), hash(i + vec2(1, 0)), f.x), mix(hash(i + vec2(0, 1)), hash(i + 1.), f.x), f.y); }
float fbm(vec2 p){ float s = 0., a = .5; for (int i = 0; i < 4; i++) { s += a * noise(p); p = p * 2.03 + 17.1; a *= .5; } return s / .94; }
float line(float d){ return smoothstep(px, -px, d); }

vec3 stars(vec2 p, float n, float size){
  vec2 g = p * n, i = floor(g), f = fract(g) - .5; float h = hash(i + seed);
  if (h < .9) return vec3(0);
  vec2 o = vec2(hash(i + 3.1), hash(i + 7.7)) - .5; float d = length(f - o * .7) / n;
  float b = (h - .9) * 10.; b *= .75 + .25 * sin(T * (1. + b * 2.) + h * 400.);
  return mix(vec3(.75, .85, 1.), vec3(1., .9, .78), hash(i + 1.7)) * b * (smoothstep(size + px, size * .2, d) + .18 * b * exp(-d * 420.));
}
// Curtains of light: a teal foot, violet above it.
vec3 curtains(vec2 p){
  vec3 c = vec3(0);
  for (int i = 0; i < 3; i++) {
    float k = float(i), bend = noise(vec2(p.x * (1.5 + k * .5) + T * .022 + k * 9., T * .016 + k * 3.));
    float foot = H + .10 + k * .105 + .17 * (bend - .35) + .035 * sin(p.x * 4.2 - T * .05 + k * 2.), d = p.y - foot;
    float ray = noise(vec2(p.x * 34. + bend * 16., T * .11 + k * 5.)) * .55 + noise(vec2(p.x * 82. + bend * 30., T * .17)) * .2 + .28;
    float part = smoothstep(.18, .72, noise(vec2(p.x * 1.35 - T * .018 + k * 4.7, k + 8.)));
    float glow = smoothstep(-.012, .03, d) * exp(-max(d, 0.) * (5.4 - k * .6)) * ray + exp(-abs(d) * 9.) * .11;
    c += glow * part * mix(vec3(.16, .92, .70), vec3(.50, .26, 1.), smoothstep(.0, .24, d + .03 * k)) * (1. - k * .18);
  }
  return c;
}
vec3 sky(vec2 p){
  float h = clamp((p.y - H) / (1. - H), 0., 1.3);
  vec3 c = mix(low, mid, smoothstep(0., .48, h)); c = mix(c, top, smoothstep(.28, 1.05, h));
  vec2 s = p - par * .15;
  if (starry > .01) {
    float band = dot(s - vec2(.25, .75), normalize(vec2(.55, 1.))), dust = fbm(s * 3.6 + 4.);
    float way = exp(-band * band * 34.) * smoothstep(.25, .8, dust) * (1. - .7 * smoothstep(.48, .7, fbm(s * 6.5 + 9.)));
    float clear = starry * smoothstep(.02, .4, h);
    c += way * vec3(.20, .22, .46) * clear;
    c += (stars(s, 26., .0016) + stars(s + 3.3, 52., .0010) * .8 + stars(s + 9.1, 92., .0008) * (.35 + way)) * clear;
  }
  if (starry > .01) {
    float n = floor(T / 11.), f = fract(T / 11.) * 9.; vec2 a = vec2(hash(vec2(n, 1.)) * 1.3 - .75, .78 + .2 * hash(vec2(n, 2.))), v = normalize(vec2(1., -.34)), q = s - a - v * f * .55;
    float l = dot(q, v), o = abs(q.x * v.y - q.y * v.x);
    c += vec3(.9, .95, 1.) * step(f, 1.) * smoothstep(-.2, 0., l) * step(l, .0) * smoothstep(.0022, .0, o) * (1. - f) * starry;
  }
  if (aurora > .01) c += curtains(vec2(s.x, p.y)) * aurora * (1. - .5 * c);
  vec2 m = s - moon; float md = length(m);
  if (moony > .01) {
    float lit = line(md - .046) * (1. - line(length(m - vec2(.021, .015)) - .040));
    c = mix(c, c * .75 + vec3(.05, .06, .11), line(md - .045) * moony * .7);
    c += vec3(.95, .88, .72) * (exp(-md * 13.) * .34 + exp(-md * 4.) * .13) * moony;
    c = mix(c, vec3(1., .955, .85) * (.9 + .1 * noise(m * 90.)), lit * moony);
  }
  float sd = length((p - sun) * vec2(.8, 1.));
  c += (1. - min(c, 1.)) * (sunCol * (exp(-sd * 2.4) * .5 + exp(-sd * 7.) * .55) + vec3(1., .9, .7) * exp(-sd * 15.) * .6) * sunny;
  c = mix(c, vec3(1., .985, .92), line(length(p - sun) - .046) * sunny);
  if (word.w > .001) {
    vec2 q = vec2((p.x - par.x * .5 - word.x) / word.z + .5, (p.y - word.y) / (word.z * .25) + .3);
    float a = texture2D(letters, clamp(q, 0., 1.)).r * step(abs(q.x - .5), .5) * step(abs(q.y - .5), .5);
    vec3 ink = mix(vec3(.97, .98, 1.), low * 1.5 + .25, .42 * smoothstep(.22, .0, p.y - word.y)) + curtains(p) * aurora * .25;
    c = mix(c, ink, a * word.w);
  }
  if (cloudy > .01) {
    vec2 q = vec2(s.x * 1.15 + T * .0045 + seed, s.y * 6.2);
    float n = fbm(q + fbm(q * .7 + 3.) * .9), d = smoothstep(.44, .74, n) * smoothstep(.0, .12, h) * (1. - smoothstep(.45, .95, h));
    float under = smoothstep(.0, .22, n - fbm(q + vec2(.05, .28) + fbm(q * .7 + 3.) * .9) + .1);
    vec3 cc = mix(mix(mid, top, .35), cloudCol, under * (.35 + .65 * exp(-sd * 1.3) * max(sunny, .25)));
    c = mix(c, cc, d * cloudy);
  }
  return c;
}
float crest(float x, float f, float s){ x = x * f + s; return noise(vec2(x, s)) * .58 + noise(vec2(x * 2.3, s + 5.)) * .25 + noise(vec2(x * 5.7, s)) * .11 + noise(vec2(x * 13., s)) * .05; }
vec3 hills(vec2 p, vec3 c){
  for (int i = 0; i < 4; i++) {
    float k = float(i), x = p.x - par.x * (.25 + k * .12);
    float y = H - .004 + (.235 - .052 * k) * crest(x, 1.5 + k * .55, seed * 3. + 11. + k * 7.3) * (1. - .35 * k * .33);
    y -= .055 * exp(-pow((x - .22) * 2.1, 2.)) * (1. + k * .3);
    if (water < .5) y -= .09 * k + .03;
    if (i == 3) y = mix(y, H + .012 + .105 * smoothstep(.42, .95, x + .02 * noise(vec2(x * 22., 1.))) + .004 * noise(vec2(x * 60., 2.)), water);
    float haze = .74 - .2 * k;
    vec3 l = mix(land, mix(low, mid, .35), haze);
    l = mix(l, mix(low, sunCol, .25 * sunny), .5 * exp(-max(p.y - H + .09 * k * (1. - water), 0.) * 30.) * (1. - k * .16));
    l += sunCol * sunny * .12 * exp(-abs(y - p.y) * 60.) * exp(-abs(p.x - sun.x) * 2.);
    c = mix(c, l, line(p.y - y));
  }
  return c;
}
vec3 house(vec2 p, vec3 c){
  vec2 q = p - vec2(.685 + par.x * .6, H + .062); float u = q.y / .115;
  vec3 wall = mix(land * 1.5 + .06, vec3(.93, .9, .93) * (low * .6 + .42), .62) * (1. - .35 * smoothstep(-.008, .01, q.x));
  if (u > .32 && u < .58) wall = mix(land, vec3(.66, .22, .27) * (low * .5 + .55), .8);
  c = mix(c, wall, line(abs(q.x) - mix(.0115, .0072, u)) * step(0., u) * step(u, 1.));
  c = mix(c, land * .6, line(max(abs(q.x) - .0115, abs(q.y - .116) - .0022)));
  c = mix(c, mix(land * .9, vec3(1., .86, .56), lamp), line(max(abs(q.x) - .0062, abs(q.y - .126) - .0085)));
  c = mix(c, land * .6, line(max(abs(q.x) * .95 + (q.y - .148), .134 - q.y)));
  vec2 l = q - vec2(0., .126); float ld = length(l), a = T * .42, side = cos(a), reach = abs(side) + .02;
  float along = l.x * sign(side) / reach, off = abs(l.y - .05 * l.x * sign(side));
  float beam = step(0., along) * smoothstep(.006 + along * .05 * reach + .012, 0., off) * exp(-along * 1.9) * smoothstep(.0, .5, reach);
  c += vec3(1., .84, .52) * lamp * (exp(-ld * 52.) * .7 + exp(-ld * 13.) * .14 + beam * .3 + pow(max(-sin(a), 0.), 40.) * exp(-ld * 16.) * .9);
  return c;
}
// rgb and how much it covers
vec4 ship(vec2 b, float aa){
  vec4 o = vec4(0); float u = clamp((b.y - .15) / .87, 0., 1.), v = clamp((b.y - .13) / .74, 0., 1.);
  float w = .46 * pow(1. - u, .72) * (1. + .1 * sin(u * 3.14)), j = .40 * pow(1. - v, .9);
  vec3 cloth = mix(mix(low, vec3(1), .52), vec3(1., .9, .75), .35 * sunny) * (.64 + .3 * max(sunny, .8)) * mix(vec3(.9, .97, 1.1), vec3(1), sunny);
  float main = smoothstep(aa, -aa, max(max(b.x + .018, -b.x - w), max(.15 + .03 * b.x - b.y, b.y - 1.02)));
  float fore = smoothstep(aa, -aa, max(max(.03 - b.x, b.x - j - .02), max(.13 + .12 * b.x - b.y, b.y - .87)));
  float seam = smoothstep(.985, 1., cos(b.y * 34. + b.x * 3.)) * .07;
  o = mix(o, vec4(cloth * (1. - .32 * smoothstep(-.02, -.5, b.x)) - seam, 1), main);
  o = mix(o, vec4(cloth * (.84 - .28 * smoothstep(.0, .45, b.x)) - seam, 1), fore);
  o = mix(o, vec4(land * .4, 1), smoothstep(aa, -aa, max(abs(b.x) - .009, max(-b.y, b.y - 1.07))));
  o = mix(o, vec4(land * .4, 1), smoothstep(aa, -aa, max(abs(b.y - .135) - .008, max(-b.x - .47, b.x))));
  o = mix(o, vec4(land * .8 + .03, 1), smoothstep(aa, -aa, max(abs(b.x + .1) - .17 + .2 * max(b.y - .05, 0.), abs(b.y - .07) - .045)));
  o = mix(o, vec4(mix(land, vec3(1., .8, .48), .25 + .75 * lamp), 1), smoothstep(aa, -aa, max(abs(abs(b.x + .1) - .07) - .032, abs(b.y - .075) - .016)));
  float sheer = .035 + .16 * b.x * b.x + .035 * b.x, keel = -.115 + .36 * pow(abs(b.x + .02), 2.6);
  float hull = max(max(b.y - sheer, keel - b.y), max(-b.x - .55 - .2 * b.y, b.x - .62 - .5 * b.y));
  o = mix(o, vec4(land * .42 + low * .04 + vec3(.5, .55, .7) * .12 * smoothstep(.03, 0., abs(b.y - sheer + .03)), 1), smoothstep(aa, -aa, hull));
  return o;
}
float pines(vec2 p, float n, float size, float s, float ground){
  float d = p.y - ground, x = p.x * n, best = d;
  for (int i = -1; i <= 1; i++) {
    float id = floor(x) + float(i), r = hash(vec2(id, s)), h = size * (.45 + .75 * r), cx = (id + .5 + (hash(vec2(id, s + 4.)) - .5) * .7) / n;
    float u = (p.y - ground + .01) / h, saw = fract(u * (9. + 4. * r)), w = (1. - u) * h * .24 * (.45 + .55 * (1. - saw)) * smoothstep(-.02, .06, u) + .0012;
    best = min(best, max(abs(p.x - cx + h * .012 * sin(u * 5. + r * 9.)) - w, max(p.y - ground - h, ground - .02 - p.y)) * .8);
  }
  return best;
}
#ifdef SKY
void main(){
  vec2 p = (gl_FragCoord.xy - .5 * R) / max(R.x / (16. / 9.), R.y) + .5;
  vec3 c = sky(vec2(p.x - .5, H + p.y * (1. - H)));
  gl_FragColor = vec4(c + (hash(gl_FragCoord.xy * .013 + fract(T)) - .5) / 160., 1);
}
#else
void main(){
  float unit = max(R.x / (16. / 9.), R.y);
  vec2 p = (gl_FragCoord.xy - .5 * R) / unit + vec2(pan, .5); vec3 c;
  float w = 0., d = H - p.y;
  if (water > .5 && d > 0.) {
    float z = 1. / (d * 5. + .05), calm = smoothstep(0., .05, d);
    w = noise(vec2(p.x * z * 5. + T * .1, z * 11. + T * .42)) * .62 + noise(vec2(p.x * z * 13. - T * .22, z * 27. + T * .7)) * .38 - .5;
    float fine = noise(vec2(p.x * z * 30. + T * .3, z * 62. + T)) - .5;
    // what the pointer stirred up: height of the water, and how steep it is towards the viewer
    float swell = 0., slope = 0.;
    if (stirred > .5) {
      vec2 g = vec2((p.x + 1.35) / 2.4, log(1. + d * 13.75) * .5576);
      swell = texture2D(waves, g).r - .50196; slope = texture2D(waves, g - vec2(0, .006)).r - texture2D(waves, g + vec2(0, .006)).r;
      w += swell * 1.9 + slope * 1.5;
    }
    vec2 m = vec2(p.x + (w * .05 + fine * .02) * (d * 2. + .05), H + d * .95 + (w * .36 + fine * .14) * (d + .012) * calm);
    c = hills(m, sky(m));
    c = mix(deep, c, mix(.9, .40, smoothstep(0., .34, d)));
    c += (mix(mid, low, .5)) * max(w, 0.) * .22 * calm + mix(mid, vec3(.8, .9, 1.), .35) * (slope * 2.1 + max(swell, 0.) * .7);
    float glit = noise(vec2(p.x * z * 15., z * 36. + T * .9)) * .65 + noise(vec2(p.x * z * 31. + T * .4, z * 71. + T * 1.3)) * .35;
    float gs = exp(-pow((p.x - sun.x) / (.035 + d * .42), 2.)) * sunny, gm = exp(-pow((p.x - moon.x - par.x * .15) / (.02 + d * .24), 2.)) * moony;
    c += sunCol * gs * (smoothstep(.56, .78, glit) * .85 + .16) + vec3(.82, .85, 1.) * gm * (smoothstep(.58, .8, glit) * .62 + .05);
    c += vec3(1., .8, .46) * lamp * exp(-pow((p.x - .685 - par.x * .6 + w * .02) / .012, 2.)) * smoothstep(.5, .8, glit) * .6 * exp(-d * 9.);
  } else { c = hills(p, sky(p)); if (water > .5) c = house(p, c); }
  if (boat.z > 0.) {
    vec2 b = (p - boat.xy - vec2(par.x * .9, 0)) / boat.z; float a = .022 * sin(T * .7) + .012 * sin(T * 1.13);
    vec2 up = mat2(cos(a), -sin(a), sin(a), cos(a)) * b; float aa = px / boat.z;
    if (b.y < -.03) {
      vec2 r = vec2(up.x + (w + .1) * (.12 + .5 * -b.y), -.14 - up.y * 1.04 + w * .2); vec4 s = ship(r, aa * 2. + .012);
      c = mix(c, mix(s.rgb * .62, deep, .3), s.a * .62 * smoothstep(-1.05, -.06, b.y));
      c += vec3(1., .78, .42) * lamp * exp(-pow((up.x + w * .25) * 13., 2.)) * smoothstep(-1.5, -.1, b.y) * .28 * (.6 + w);
      c += mix(low, vec3(1), .35) * .3 * smoothstep(.02, 0., abs(b.y + .085 + .012 * sin(b.x * 30. + T * 2.))) * smoothstep(.66, .3, abs(b.x));
    }
    vec4 s = ship(up, aa); c = mix(c, s.rgb, s.a * step(-.12, up.y));
    float ml = length(up - vec2(0, 1.09)); c += vec3(1., .82, .5) * (lamp * .8 + .2) * (smoothstep(.022, .010, ml) + exp(-ml * 15.) * .5);
  }
  float x = p.x - par.x * 1.6, edge = smoothstep(.1, .95, -x) * .15 + smoothstep(.36, .95, x) * .15;
  float g2 = .012 + edge + .012 * noise(vec2(x * 7., 3.)), g1 = -.045 + edge * 1.05 + .012 * noise(vec2(x * 9., 8.));
  float gap = smoothstep(.02, .3, abs(x - .1)) * step(.5, water) + step(water, .5);
  float back = pines(vec2(x, p.y), 21., .135 * gap, seed + 2., g2), front = pines(vec2(x - par.x * .8, p.y), 12., .225 * gap, seed + 5., g1);
  c = mix(c, mix(land * .5, low, .09), line(back)); c = mix(c, land * .2, line(front));
  c *= 1. - .22 * pow(length((gl_FragCoord.xy / R - .5) * vec2(.9, 1.)) * 1.35, 3.);
  gl_FragColor = vec4(c + (hash(gl_FragCoord.xy * .013 + fract(T)) - .5) / 160., 1);
}
#endif`;
  const rgb = (h) => [1, 3, 5].map((i) => parseInt(h.slice(i, i + 2), 16) / 255);
  // The colors of the hours: the sky from top to horizon, the water, the land, the sun, the clouds.
  const HOURS = [
    [0, "#040819", "#0d1a47", "#2c4184", "#050b22", "#080e2b", "#ff9a62", "#46589c"],
    [0.35, "#080f31", "#242a6b", "#6a5a9c", "#0a1031", "#0d1236", "#ff8a5c", "#7d6fae"],
    [0.6, "#152153", "#5c4a8c", "#e08a86", "#171a48", "#191a47", "#ff8f5e", "#f0938c"],
    [0.8, "#2f4e8e", "#b0809f", "#ffad7c", "#2c3568", "#2a2b5b", "#ffb070", "#ffb59a"],
    [1, "#4178b6", "#d3b3b6", "#ffc88c", "#40588c", "#3a3a68", "#ffbf78", "#ffe0bd"],
  ].map(([t, ...c]) => [t, c.map(rgb)]);
  const clamp = (x, a = 0, b = 1) => Math.min(b, Math.max(a, x)),
    part = (x, a, b) => clamp((x - a) / (b - a)),
    mix = (a, b, x) => a + (b - a) * x;
  const NAMES = ["top", "mid", "low", "deep", "land", "sunCol", "cloudCol"];
  function hour(t) {
    const i = Math.max(
        1,
        HOURS.findIndex((h) => h[0] >= t),
      ),
      [a, from] = HOURS[i - 1],
      [b, to] = HOURS[i],
      k = part(t, a, b);
    return {
      ...Object.fromEntries(NAMES.map((n, c) => [n, from[c].map((v, j) => mix(v, to[c][j], k))])),
      sun: [mix(0.13, 0.2, t), mix(0.25, 0.535, part(t, 0.5, 1))],
      sunny: part(t, 0.45, 0.85),
      moon: [mix(0.63, 0.66, t), mix(0.79, 0.92, t)],
      moony: 1 - part(t, 0.55, 0.9),
      starry: 1 - part(t, 0.3, 0.72),
      cloudy: mix(0.5, 0.85, part(t, 0.2, 0.8)),
      lamp: 1 - part(t, 0.7, 0.95),
      aurora: 1 - part(t, 0.2, 0.55),
      word: [0, 0, 1, 0],
      boat: [mix(0.34, -0.13, t), 0.245, 0.235],
      water: 1,
      seed: 2,
    };
  }
  // The water as a grid of heights that waves run through. The pointer pushes it down along its way, so a stroke leaves one
  // wake and no row of rings. Rows are closer together towards the horizon, like the water itself.
  const WIDE = 300,
    FAR = 346,
    EDGE = 10;
  class Pool {
    constructor(gl) {
      Object.assign(this, {
        gl,
        now: new Float32Array(WIDE * FAR),
        old: new Float32Array(WIDE * FAR),
        bytes: new Uint8Array(WIDE * FAR),
        at: null,
        to: null,
        awake: false,
        last: 0,
        rest: 0,
        quiet: 0,
      });
      gl.activeTexture(gl.TEXTURE1);
      gl.bindTexture(gl.TEXTURE_2D, gl.createTexture());
      for (const [p, v] of [
        [gl.TEXTURE_MIN_FILTER, gl.LINEAR],
        [gl.TEXTURE_MAG_FILTER, gl.LINEAR],
        [gl.TEXTURE_WRAP_S, gl.CLAMP_TO_EDGE],
        [gl.TEXTURE_WRAP_T, gl.CLAMP_TO_EDGE],
      ])
        gl.texParameteri(gl.TEXTURE_2D, p, v);
      gl.activeTexture(gl.TEXTURE0);
    }
    // x in the picture, d below the horizon
    point(x, d, drop) {
      if (d < 0.004) return this.leave();
      this.to = [((x + 1.35) / 2.4) * WIDE, Math.log(1 + d * 13.75) * 0.5576 * FAR];
      if (!this.at) this.at = [...this.to];
      if (drop) {
        this.at = [...this.to];
        this.press(...this.to, 3.6, 0.9);
      }
      this.awake = true;
      this.quiet = 0;
    }
    leave() {
      this.at = this.to = null;
    }
    press(x, y, size, depth) {
      const n = Math.ceil(size * 2.5),
        { now, old } = this;
      for (let j = Math.max(1, Math.round(y) - n); j <= Math.min(FAR - 2, Math.round(y) + n); j++)
        for (let i = Math.max(1, Math.round(x) - n); i <= Math.min(WIDE - 2, Math.round(x) + n); i++) {
          const v = depth * Math.exp(-((i - x) ** 2 + (j - y) ** 2) / (size * size));
          now[j * WIDE + i] -= v;
          old[j * WIDE + i] -= v * 0.9;
        }
    }
    flow(time) {
      this.rest = Math.min(4, this.rest + (this.last ? time - this.last : 0) * 60);
      this.last = time;
      for (; this.rest >= 1; this.rest--) {
        if (this.to) {
          // glides after the pointer and presses evenly along the way
          const dx = (this.to[0] - this.at[0]) * 0.3,
            dy = (this.to[1] - this.at[1]) * 0.3,
            way = Math.hypot(dx, dy),
            n = Math.ceil(way / 1.2);
          for (let k = 1; k <= n && way > 0.05; k++)
            this.press(this.at[0] + (dx * k) / n, this.at[1] + (dy * k) / n, 2.1, (0.21 * Math.min(1, way / 1.5)) / Math.max(1, n ** 0.35));
          this.at[0] += dx;
          this.at[1] += dy;
        }
        this.step();
      }
      const { gl, now, bytes } = this;
      let most = 0;
      for (let i = 0; i < now.length; i++) {
        const v = now[i] * 3;
        if (v > most) most = v;
        else if (-v > most) most = -v;
        bytes[i] = 128 + (127 * v) / (1 + Math.abs(v));
      }
      if (most < 0.02 && ++this.quiet > 30) {
        this.awake = false;
        this.last = 0;
        now.fill(0);
        this.old.fill(0);
      }
      gl.activeTexture(gl.TEXTURE1);
      gl.pixelStorei(gl.UNPACK_FLIP_Y_WEBGL, false);
      gl.pixelStorei(gl.UNPACK_ALIGNMENT, 1);
      gl.texImage2D(gl.TEXTURE_2D, 0, gl.LUMINANCE, WIDE, FAR, 0, gl.LUMINANCE, gl.UNSIGNED_BYTE, bytes);
      gl.activeTexture(gl.TEXTURE0);
    }
    step() {
      const { now, old } = this;
      for (let j = 1; j < FAR - 1; j++) {
        const shore = Math.min(1, 0.88 + (0.12 * Math.min(j, FAR - 1 - j)) / EDGE);
        for (let i = j * WIDE + 1, end = i + WIDE - 2; i < end; i++) {
          const v = now[i],
            round =
              (now[i - 1] + now[i + 1] + now[i - WIDE] + now[i + WIDE]) * 0.2 +
              (now[i - WIDE - 1] + now[i - WIDE + 1] + now[i + WIDE - 1] + now[i + WIDE + 1]) * 0.05;
          old[i] = (v + (v - old[i]) * 0.985 + (round - v) * 0.34) * 0.992 * shore;
        }
      }
      this.now = old;
      this.old = now;
    }
  }
  window.Bay = class {
    constructor(canvas, { limit = 1.5e6, keep = false, sky = false } = {}) {
      Object.assign(this, { canvas, limit, t: 0, pan: 0, lift: 0, par: [0, 0], sharp: 1, slow: 0, look: null, pool: null });
      const gl = (this.gl = canvas.getContext("webgl", {
        antialias: false,
        alpha: false,
        preserveDrawingBuffer: keep,
        powerPreference: "low-power",
      }));
      if (!gl) return;
      const make = (type, text) => {
        const s = gl.createShader(type);
        gl.shaderSource(s, text);
        gl.compileShader(s);
        return s;
      };
      const fs = make(gl.FRAGMENT_SHADER, (sky ? "#define SKY\n" : "") + FRAGMENT),
        program = gl.createProgram();
      gl.attachShader(program, make(gl.VERTEX_SHADER, "attribute vec2 a; void main(){ gl_Position = vec4(a, 0, 1); }"));
      gl.attachShader(program, fs);
      gl.linkProgram(program);
      if (!gl.getProgramParameter(program, gl.LINK_STATUS)) {
        console.warn(gl.getShaderInfoLog(fs));
        this.gl = null;
        return;
      }
      gl.useProgram(program);
      gl.bindBuffer(gl.ARRAY_BUFFER, gl.createBuffer());
      gl.bufferData(gl.ARRAY_BUFFER, new Float32Array([-1, -1, 3, -1, -1, 3]), gl.STATIC_DRAW);
      gl.enableVertexAttribArray(0);
      gl.bindAttribLocation(program, 0, "a");
      gl.vertexAttribPointer(0, 2, gl.FLOAT, false, 0, 0);
      const at = {};
      this.put = (n, ...v) => gl[`uniform${v.length}f`]((at[n] ??= gl.getUniformLocation(program, n)), ...v);
      gl.uniform1i(gl.getUniformLocation(program, "letters"), 0);
      gl.uniform1i(gl.getUniformLocation(program, "waves"), 1);
      canvas.addEventListener("webglcontextlost", () => {
        this.gl = null;
        canvas.style.visibility = "hidden";
      });
    }
    // Writes a word into the sky, where the hills can stand in front of it and the water reflects it.
    write(text, font) {
      const { gl } = this,
        c = document.createElement("canvas"),
        x = c.getContext("2d");
      if (!gl) return;
      c.width = 2048;
      c.height = 512;
      x.fillRect(0, 0, 2048, 512);
      x.fillStyle = "#fff";
      x.textAlign = "center";
      x.font = font(100);
      x.letterSpacing = "-4px";
      const size = (100 * 2010) / x.measureText(text).width;
      x.font = font(size);
      x.letterSpacing = `${-0.04 * size}px`;
      x.fillText(text, 1024 - 0.02 * size, 512 * 0.7);
      gl.bindTexture(gl.TEXTURE_2D, gl.createTexture());
      gl.pixelStorei(gl.UNPACK_FLIP_Y_WEBGL, true);
      gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGB, gl.RGB, gl.UNSIGNED_BYTE, c);
      gl.generateMipmap(gl.TEXTURE_2D);
      gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, gl.LINEAR_MIPMAP_LINEAR);
      for (const p of [gl.TEXTURE_WRAP_S, gl.TEXTURE_WRAP_T]) gl.texParameteri(gl.TEXTURE_2D, p, gl.CLAMP_TO_EDGE);
      this.written = true;
    }
    // The pointer is at a place on the screen. `drop` is a tap. Away from the water it lets go.
    touch(x, y, drop) {
      if (!this.gl) return;
      const r = this.canvas.getBoundingClientRect(),
        unit = Math.max((r.width * 9) / 16, r.height),
        d = y - r.top - r.height / 2;
      (this.pool ??= new Pool(this.gl)).point((x - r.left - r.width / 2) / unit + this.pan, 0.365 - 0.5 + d / unit, drop);
    }
    let() {
      this.pool?.leave();
    }
    fit(w, h) {
      const s = Math.min(devicePixelRatio || 1, Math.sqrt(this.limit / (w * h))) * this.sharp,
        W = Math.max(1, Math.round(w * s)),
        H = Math.max(1, Math.round(h * s));
      if (this.canvas.width !== W || this.canvas.height !== H) {
        this.canvas.width = W;
        this.canvas.height = H;
      }
    }
    draw(time) {
      const {
        gl,
        put,
        canvas: { width: W, height: H },
      } = this;
      if (!gl) return;
      if (this.pool?.awake) this.pool.flow(time);
      const look = { ...hour(this.t), ...this.look };
      gl.viewport(0, 0, W, H);
      put("R", W, H);
      put("T", time + 40);
      put("pan", this.pan);
      put("px", 0.75 / Math.max(W / (16 / 9), H));
      put("par", ...this.par);
      for (const [n, v] of Object.entries(look)) put(n, ...[v].flat().map((x, i) => (n === "moon" && i === 1 ? x - this.lift : x)));
      put("stirred", this.pool?.awake ? 1 : 0);
      gl.drawArrays(gl.TRIANGLES, 0, 3);
    }
    // Draws less sharply where the graphics card can't keep up.
    pace(ms) {
      this.slow = this.slow * 0.9 + ms * 0.1;
      if (this.slow > 26 && this.sharp > 0.45) {
        this.sharp *= 0.8;
        this.slow = 16;
      }
    }
  };
  Bay.rgb = rgb;
  Bay.names = NAMES;
}
