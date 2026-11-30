// Hero background: slow tide lines (contours of a drifting noise field) in the icon's coral
// over the theme's background. Raw WebGL 1, one fullscreen triangle. Loaded after the page
// is painted; the CSS gradient under the canvas stays the fallback.
(function () {
  var canvas = document.getElementById('hero-canvas');
  if (!canvas || !window.WebGLRenderingContext) return;

  var FRAG = [
    'precision mediump float;',
    'uniform vec2 R;uniform float T;uniform vec3 A,B,C;uniform float LA,GA;',
    'float h(vec2 p){return fract(sin(dot(p,vec2(127.1,311.7)))*43758.5453);}',
    'float n(vec2 p){vec2 i=floor(p),f=fract(p);f=f*f*(3.-2.*f);',
    ' return mix(mix(h(i),h(i+vec2(1.,0.)),f.x),mix(h(i+vec2(0.,1.)),h(i+1.),f.x),f.y);}',
    'float fbm(vec2 p){return .5*n(p)+.3*n(p*2.03+7.1)+.2*n(p*4.07+3.3);}',
    'void main(){',
    ' vec2 uv=gl_FragCoord.xy/R;',
    ' vec2 p=(gl_FragCoord.xy-.5*R)/max(R.y,R.x*.55)*2.4;',
    ' float t=T*.035;',
    ' vec2 q=vec2(fbm(p+vec2(0.,t)),fbm(p+vec2(5.2,1.3)-t*.7));',
    ' float f=fbm(p*.9+1.7*q+vec2(t*.4,0.));',
    ' float b=f*11.;',
    ' float d=abs(fract(b)-.5);',
    ' float w=max(fwidth(b),1e-3);',
    ' float line=1.-smoothstep(.0,w*1.3,d-.5+w*.9);',
    ' float right=smoothstep(.05,.85,uv.x*.8+(1.-uv.y)*.15+.1);',
    ' vec2 g=uv-vec2(.86,.62);g.x*=R.x/R.y;',
    ' float glow=exp(-dot(g,g)*2.6)*GA;',
    ' vec3 col=mix(B,A,uv.y);',
    ' col=mix(col,C,glow);',
    ' col=mix(col,C,line*LA*right*(.45+.55*smoothstep(.25,.75,q.x)));',
    ' gl_FragColor=vec4(col,1.);',
    '}'
  ].join('\n');
  var VERT = 'attribute vec2 P;void main(){gl_Position=vec4(P,0.,1.);}';

  var reduce = window.matchMedia('(prefers-reduced-motion: reduce)');
  var dark = window.matchMedia('(prefers-color-scheme: dark)');
  var gl, prog, loc = {}, raf = 0, visible = true, last = 0, t0 = performance.now();

  function hex(v) {
    v = v.trim().replace('#', '');
    return [0, 2, 4].map(function (i) { return parseInt(v.substr(i, 2), 16) / 255; });
  }

  function colours() {
    var s = getComputedStyle(document.documentElement);
    gl.uniform3fv(loc.A, hex(s.getPropertyValue('--sh-top') || '#fbf6f0'));
    gl.uniform3fv(loc.B, hex(s.getPropertyValue('--sh-bottom') || '#f1e4d8'));
    gl.uniform3fv(loc.C, hex(s.getPropertyValue('--sh-line') || '#db6c49'));
    gl.uniform1f(loc.LA, dark.matches ? 0.34 : 0.3);
    gl.uniform1f(loc.GA, dark.matches ? 0.26 : 0.2);
  }

  function init() {
    gl = canvas.getContext('webgl', { alpha: false, antialias: false, depth: false, powerPreference: 'low-power' });
    if (!gl || !gl.getExtension('OES_standard_derivatives')) return false;
    function sh(type, src) {
      var s = gl.createShader(type);
      gl.shaderSource(s, src);
      gl.compileShader(s);
      return gl.getShaderParameter(s, gl.COMPILE_STATUS) ? s : null;
    }
    var vs = sh(gl.VERTEX_SHADER, VERT);
    var fs = sh(gl.FRAGMENT_SHADER, '#extension GL_OES_standard_derivatives : enable\n' + FRAG);
    if (!vs || !fs) return false;
    prog = gl.createProgram();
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
    ['R', 'T', 'A', 'B', 'C', 'LA', 'GA'].forEach(function (k) { loc[k] = gl.getUniformLocation(prog, k); });
    colours();
    return true;
  }

  function resize() {
    var dpr = Math.min(window.devicePixelRatio || 1, 1.5);
    var w = Math.round(canvas.clientWidth * dpr), h = Math.round(canvas.clientHeight * dpr);
    if (canvas.width !== w || canvas.height !== h) {
      canvas.width = w;
      canvas.height = h;
      gl.viewport(0, 0, w, h);
    }
    gl.uniform2f(loc.R, w, h);
  }

  function draw(now) {
    resize();
    gl.uniform1f(loc.T, reduce.matches ? 40 : (now - t0) / 1000 + 40);
    gl.drawArrays(gl.TRIANGLES, 0, 3);
    canvas.classList.add('on');
  }

  // About 30 frames a second is plenty for motion this slow.
  function frame(now) {
    raf = 0;
    if (!running()) return;
    if (now - last > 32) { last = now; draw(now); }
    raf = requestAnimationFrame(frame);
  }

  function running() { return gl && !gl.isContextLost() && visible && !document.hidden && !reduce.matches; }

  function update() {
    if (!gl || gl.isContextLost()) return;
    if (running()) { if (!raf) raf = requestAnimationFrame(frame); }
    else if (reduce.matches) draw(performance.now());
  }

  if (!init()) return;
  update();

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
