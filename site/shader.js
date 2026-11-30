// Hero background: warm ribbons of a domain-warped noise field in the icon's coral and amber
// over the theme's background, with film grain. The pointer (followed by a critically damped
// spring) draws the field towards it and swirls it; a click or tap sends a ripple. Raw WebGL 1,
// one fullscreen triangle, no loops. Loaded after the page is painted; the CSS gradient under
// the canvas stays the fallback.
(function () {
  var canvas = document.getElementById('hero-canvas');
  var hero = canvas && canvas.parentNode;
  if (!canvas || !window.WebGLRenderingContext) return;

  var FRAG = [
    '#ifdef GL_FRAGMENT_PRECISION_HIGH',
    'precision highp float;',
    '#else',
    'precision mediump float;',
    '#endif',
    'uniform vec2 R;uniform float T,DK;uniform vec3 M,K,A,B,C,D;',
    'float h(vec2 p){return fract(sin(dot(p,vec2(127.1,311.7)))*43758.5453);}',
    'float n(vec2 p){vec2 i=floor(p),f=fract(p);f=f*f*(3.-2.*f);',
    ' return mix(mix(h(i),h(i+vec2(1.,0.)),f.x),mix(h(i+vec2(0.,1.)),h(i+1.),f.x),f.y);}',
    'float fbm(vec2 p){return .5*n(p)+.3*n(p*2.03+7.1)+.2*n(p*4.01+3.3);}',
    'void main(){',
    ' vec2 fc=gl_FragCoord.xy,uv=fc/R;float s=1./R.y;',
    ' vec2 p=(fc-.5*R)*s;',
    // The pointer: pull the field in and swirl it around the smoothed position.
    ' vec2 dm=p-(M.xy-.5*R)*s;float pull=M.z*exp(-dot(dm,dm)*7.);',
    ' p-=dm*pull*.6;p+=vec2(-dm.y,dm.x)*pull*.45;',
    // The click: one expanding ring that pushes the field outwards and fades.
    ' vec2 dk=p-(K.xy-.5*R)*s;float rk=length(dk);',
    ' float ring=exp(-pow((rk-K.z*.6)*9.,2.))*exp(-K.z*1.3);',
    ' p+=dk/(rk+1e-3)*ring*.06;',
    ' float t=T*.05;vec2 q=p*1.5;',
    ' vec2 w=vec2(fbm(q+vec2(0.,t)),fbm(q+vec2(5.2,1.3)-t*.8));',
    ' vec2 v=vec2(fbm(q+2.*w+vec2(1.7,9.2)+t*.6),fbm(q+2.*w+vec2(8.3,2.8)-t*.4));',
    ' float f=fbm(q+2.4*v);',
    ' float band=.5+.5*sin((f*6.+w.x*2.5)*6.2832);',
    ' float rib=pow(band,10.),fold=smoothstep(.25,.85,f);',
    ' float side=smoothstep(.05,.8,uv.x*.95+.2*(1.-uv.y));',
    ' vec3 col=mix(B,A,uv.y);',
    ' vec3 tint=mix(C,D,smoothstep(.35,.7,v.y));',
    ' float amt=(fold*.42+rib*.6)*side+pull*.3+ring*.7;',
    ' col=mix(col,tint,clamp(amt,0.,1.)*mix(.5,.64,DK));',
    ' col*=1.-(1.-DK)*.07*(1.-fold)*side;',
    ' col+=(h(fc+fract(T*7.)*91.7)-.5)*mix(.035,.05,DK);',
    ' gl_FragColor=vec4(col,1.);',
    '}'
  ].join('\n');
  var VERT = 'attribute vec2 P;void main(){gl_Position=vec4(P,0.,1.);}';

  var reduce = window.matchMedia('(prefers-reduced-motion: reduce)');
  var dark = window.matchMedia('(prefers-color-scheme: dark)');
  var gl, loc = {}, raf = 0, visible = true, last = 0, t0 = performance.now(), dpr = 1;
  // Pointer in CSS pixels from the canvas' top left: target, spring position and velocity,
  // presence (0..1) and its target; the click's position and time.
  var tx = 0, ty = 0, px = 0, py = 0, vx = 0, vy = 0, pres = 0, presT = 0, kx = 0, ky = 0, kt = -1e9;

  function hex(v) {
    v = v.trim().replace('#', '');
    return [0, 2, 4].map(function (i) { return parseInt(v.substr(i, 2), 16) / 255; });
  }

  function colours() {
    var s = getComputedStyle(document.documentElement);
    function c(name, fallback) { return hex(s.getPropertyValue(name) || fallback); }
    gl.uniform3fv(loc.A, c('--sh-top', '#fbf6f0'));
    gl.uniform3fv(loc.B, c('--sh-bottom', '#f0e2d5'));
    gl.uniform3fv(loc.C, c('--sh-line', '#d9653f'));
    gl.uniform3fv(loc.D, c('--sh-hi', '#e9a066'));
    gl.uniform1f(loc.DK, dark.matches ? 1 : 0);
  }

  function init() {
    gl = canvas.getContext('webgl', { alpha: false, antialias: false, depth: false, powerPreference: 'low-power' });
    if (!gl) return false;
    function sh(type, src) {
      var s = gl.createShader(type);
      gl.shaderSource(s, src);
      gl.compileShader(s);
      return gl.getShaderParameter(s, gl.COMPILE_STATUS) ? s : null;
    }
    var vs = sh(gl.VERTEX_SHADER, VERT), fs = sh(gl.FRAGMENT_SHADER, FRAG);
    if (!vs || !fs) return false;
    var prog = gl.createProgram();
    gl.attachShader(prog, vs);
    gl.attachShader(prog, fs);
    gl.linkProgram(prog);
    if (!gl.getProgramParameter(prog, gl.LINK_STATUS)) return false;
    gl.useProgram(prog);
    gl.bindBuffer(gl.ARRAY_BUFFER, gl.createBuffer());
    gl.bufferData(gl.ARRAY_BUFFER, new Float32Array([-1, -1, 3, -1, -1, 3]), gl.STATIC_DRAW);
    var p = gl.getAttribLocation(prog, 'P');
    gl.enableVertexAttribArray(p);
    gl.vertexAttribPointer(p, 2, gl.FLOAT, false, 0, 0);
    ['R', 'T', 'DK', 'M', 'K', 'A', 'B', 'C', 'D'].forEach(function (k) { loc[k] = gl.getUniformLocation(prog, k); });
    colours();
    return true;
  }

  function resize() {
    dpr = Math.min(window.devicePixelRatio || 1, 1.5);
    var w = Math.round(canvas.clientWidth * dpr), h = Math.round(canvas.clientHeight * dpr);
    if (canvas.width !== w || canvas.height !== h) {
      canvas.width = w;
      canvas.height = h;
      gl.viewport(0, 0, w, h);
    }
    gl.uniform2f(loc.R, w, h);
  }

  // Critically damped spring towards the pointer; frame-rate independent.
  function step(dt) {
    var k = 42, c = 2 * Math.sqrt(k);
    vx += ((tx - px) * k - vx * c) * dt;
    vy += ((ty - py) * k - vy * c) * dt;
    px += vx * dt;
    py += vy * dt;
    pres += (presT - pres) * (1 - Math.exp(-dt * 2.5));
  }

  function draw(now) {
    resize();
    var h = canvas.height, still = reduce.matches;
    gl.uniform1f(loc.T, still ? 40 : (now - t0) / 1000 + 40);
    gl.uniform3f(loc.M, px * dpr, h - py * dpr, still ? 0 : pres);
    gl.uniform3f(loc.K, kx * dpr, h - ky * dpr, still ? 99 : (now - kt) / 1000);
    gl.drawArrays(gl.TRIANGLES, 0, 3);
    canvas.classList.add('on');
  }

  // Every frame while the pointer acts, about 30 a second while the field drifts alone.
  function frame(now) {
    raf = 0;
    if (!running()) return;
    var dt = Math.min((now - last) / 1000, 0.05), busy = pres > 0.01 || presT > 0 || now - kt < 3000;
    if (busy || dt > 0.032) { step(dt); last = now; draw(now); }
    raf = requestAnimationFrame(frame);
  }

  function running() { return gl && !gl.isContextLost() && visible && !document.hidden && !reduce.matches; }

  function update() {
    if (!gl || gl.isContextLost()) return;
    if (running()) { if (!raf) { last = performance.now(); raf = requestAnimationFrame(frame); } }
    else if (reduce.matches) draw(performance.now());
  }

  function at(e) {
    var r = canvas.getBoundingClientRect();
    tx = e.clientX - r.left;
    ty = e.clientY - r.top;
  }

  if (!init()) return;
  px = tx = canvas.clientWidth * 0.75;
  py = ty = canvas.clientHeight * 0.45;
  update();

  hero.addEventListener('pointermove', function (e) { at(e); presT = 1; update(); });
  hero.addEventListener('pointerleave', function () { presT = 0; });
  hero.addEventListener('pointerdown', function (e) {
    at(e);
    kx = tx;
    ky = ty;
    kt = performance.now();
    presT = 1;
    update();
  });
  hero.addEventListener('pointerup', function (e) { if (e.pointerType !== 'mouse') presT = 0; });
  hero.addEventListener('pointercancel', function () { presT = 0; });

  new IntersectionObserver(function (e) { visible = e[0].isIntersecting; update(); }).observe(canvas);
  document.addEventListener('visibilitychange', update);
  window.addEventListener('resize', function () { if (reduce.matches) update(); });
  function onChange(mq, f) { mq.addEventListener ? mq.addEventListener('change', f) : mq.addListener(f); }
  onChange(reduce, update);
  onChange(dark, function () { if (gl && !gl.isContextLost()) { colours(); draw(performance.now()); update(); } });

  canvas.addEventListener('webglcontextlost', function (e) {
    e.preventDefault();
    if (raf) cancelAnimationFrame(raf);
    raf = 0;
    canvas.classList.remove('on');
  });
  canvas.addEventListener('webglcontextrestored', function () { if (init()) update(); });
})();
