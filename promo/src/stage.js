/* 大禹磁盘管理器 · 宣传片 —— 确定性时间轴 (seek(t))，由 Playwright 逐帧渲染 */
(() => {
  'use strict';
  const $ = (id) => document.getElementById(id);
  const clamp = (v, a = 0, b = 1) => Math.min(b, Math.max(a, v));
  const lerp = (a, b, k) => a + (b - a) * k;
  const prog = (t, a, b) => clamp((t - a) / (b - a));
  const ease = {
    outQuad: (k) => 1 - (1 - k) * (1 - k),
    inOutQuad: (k) => (k < 0.5 ? 2 * k * k : 1 - Math.pow(-2 * k + 2, 2) / 2),
    outCubic: (k) => 1 - Math.pow(1 - k, 3),
    inOutCubic: (k) => (k < 0.5 ? 4 * k * k * k : 1 - Math.pow(-2 * k + 2, 3) / 2),
    outQuint: (k) => 1 - Math.pow(1 - k, 5),
    outBack: (k) => { const c1 = 1.70158, c3 = c1 + 1; return 1 + c3 * Math.pow(k - 1, 3) + c1 * Math.pow(k - 1, 2); },
  };

  // ---------------------------------------------------------------- timeline
  const T = {
    end: 78.8,
    scenes: [
      { id: 's0', s: 0.0, e: 10.6 },
      { id: 's1', s: 10.6, e: 20.9 },
      { id: 's2', s: 20.9, e: 32.6 },
      { id: 's3', s: 32.6, e: 46.9 },
      { id: 's4', s: 46.9, e: 58.3 },
      { id: 's5', s: 58.3, e: 66.9 },
      { id: 's6', s: 66.9, e: 78.8 },
    ],
  };

  // ---------------------------------------------------------------- helpers
  function rise(node, t, t0, dur = 0.55, y = 38, e = ease.outCubic) {
    const k = prog(t, t0, t0 + dur);
    const ek = e(k);
    node.style.opacity = clamp(k * 1.35);
    node.style.transform = `translateY(${(1 - ek) * y}px)`;
    return k;
  }
  function pop(node, t, t0, dur = 0.5, sFrom = 0.55, x = 0, y = 0) {
    const k = prog(t, t0, t0 + dur);
    const e = ease.outBack(k);
    node.style.opacity = clamp(k * 2.4);
    node.style.transform = `translate(${(1 - e) * x}px, ${(1 - e) * y}px) scale(${lerp(sFrom, 1, e)})`;
    return k;
  }
  function slideInX(node, t, t0, dur = 0.55, dx = 140, dy = 0, sFrom = 0.96) {
    const k = prog(t, t0, t0 + dur);
    const e = ease.outCubic(k);
    node.style.opacity = clamp(k * 1.3);
    node.style.transform = `translate(${(1 - e) * dx}px, ${(1 - e) * dy}px) scale(${lerp(sFrom, 1, e)})`;
    return k;
  }
  function fadeIO(node, t, tIn, dIn, tOut, dOut, restOpacity = 1) {
    const a = prog(t, tIn, tIn + dIn);
    const b = tOut === Infinity ? 0 : prog(t, tOut, tOut + dOut);
    node.style.opacity = clamp(a * (1 - b)) * restOpacity;
    return a * (1 - b);
  }
  const ARROW_TIP = { x: 9.6, y: 4.8 };
  function placeCursor(node, x, y, press = 0) {
    node.style.transform = `translate(${x - ARROW_TIP.x}px, ${y - ARROW_TIP.y}px) scale(${1 - press * 0.16})`;
  }
  function clickFx(node, t, t0) {
    const k = prog(t, t0, t0 + 0.5);
    if (k <= 0 || k >= 1) { node.style.opacity = 0; return; }
    node.style.opacity = (1 - k) * 0.9;
    node.style.transform = `translate(${node._x}px, ${node._y}px) scale(${lerp(0.35, 1.7, ease.outCubic(k))})`;
  }
  function ringAt(node, x, y) { node._x = x; node._y = y; }
  function zoomT(s, smax, f, m) {
    const z = (s - 1) / (smax - 1);
    const tx = (m.x - f.x * s) * z;
    const ty = (m.y - f.y * s) * z;
    return { s, tx, ty, z };
  }

  // ---------------------------------------------------------------- particles
  function mulberry32(a) {
    return function () {
      a |= 0; a = (a + 0x6D2B79F5) | 0;
      let t = Math.imul(a ^ (a >>> 15), 1 | a);
      t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
      return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
    };
  }
  function makeParticles(containerId, seed, count) {
    const box = $(containerId);
    const rnd = mulberry32(seed);
    const list = [];
    for (let i = 0; i < count; i++) {
      const p = document.createElement('span');
      p.className = 'particle';
      const size = lerp(2, 5.5, rnd());
      p.style.width = size + 'px';
      p.style.height = size + 'px';
      const tint = rnd();
      p.style.background = tint > 0.72 ? '#ffd98a' : (tint > 0.4 ? '#8fd0ff' : '#7fe6ff');
      box.appendChild(p);
      list.push({
        el: p, x: rnd() * 1920, y: rnd() * 1080, sp: lerp(8, 28, rnd()),
        amp: lerp(6, 30, rnd()), f: lerp(0.25, 0.8, rnd()), ph: rnd() * 6.28,
        tw: lerp(0.5, 1.6, rnd()), a: lerp(0.25, 0.75, rnd()),
      });
    }
    return list;
  }
  const particleSets = [
    { parts: makeParticles('s0-particles', 11, 34), active: (t) => t < 10.9 },
    { parts: makeParticles('s1-particles', 23, 40), active: (t) => t > 10.4 && t < 21.2 },
    { parts: makeParticles('s4-particles', 37, 36), active: (t) => t > 46.7 && t < 55.8 },
    { parts: makeParticles('s6-particles', 51, 44), active: (t) => t > 66.7 },
  ];
  function drawParticles(t) {
    for (const set of particleSets) {
      if (!set.active(t)) continue;
      for (const p of set.parts) {
        const y = ((p.y - t * p.sp) % 1080 + 1080) % 1080;
        const x = p.x + Math.sin(t * p.f + p.ph) * p.amp;
        const tw = 0.45 + 0.55 * Math.pow(Math.sin(t * p.tw + p.ph), 2);
        p.el.style.transform = `translate3d(${x.toFixed(1)}px, ${y.toFixed(1)}px, 0)`;
        p.el.style.opacity = (p.a * tw).toFixed(3);
      }
    }
  }
  const ribbons = Array.from(document.querySelectorAll('.ribbon-flow'));
  function drawRibbons(t) {
    ribbons.forEach((p, i) => {
      const off = -(((t * (62 + (i % 3) * 14)) + i * 19) % 66);
      p.style.strokeDashoffset = off.toFixed(2);
      p.style.transform = `translateY(${(Math.sin(t * 0.55 + i * 1.3) * 12).toFixed(2)}px)`;
    });
  }

  // ================================================================ S0
  const s0 = {
    eyebrow: $('s0-eyebrow'), h1: $('s0-h1'), throw: $('s0-throw'), slash: $('s0-slash'),
    l1: $('s0-l1'), l2: $('s0-l2'), underline: $('s0-underline'),
    gauge: $('s0-gauge'), cap: $('s0-gauge-cap'), ringA: $('s0-ring-amber'), ringR: $('s0-ring-red'),
    used: $('s0-used'), free: $('s0-free'),
    cards: [$('s0-card1'), $('s0-card2'), $('s0-card3')],
    C: 2 * Math.PI * 182,
  };
  function seekS0(t) {
    rise(s0.eyebrow, t, 0.18, 0.5, 22);
    // h1
    const hk = prog(t, 0.42, 1.05);
    const hb = ease.outBack(hk);
    s0.h1.style.opacity = clamp(hk * 2);
    s0.h1.style.transform = `translateY(${(1 - ease.outCubic(hk)) * 46}px) scale(${lerp(0.86, 1, hb)})`;
    s0.h1.style.transformOrigin = '0 60%';

    // gauge fill
    let pct = lerp(0, 97.2, ease.outCubic(prog(t, 0.35, 1.5)));
    pct += lerp(0, 0.7, ease.outCubic(prog(t, 2.05, 2.65)));
    pct += lerp(0, 0.8, ease.outCubic(prog(t, 2.75, 3.35)));
    pct += lerp(0, 0.8, ease.outCubic(prog(t, 3.38, 4.05)));
    pct += lerp(0, 0.0, prog(t, 4.4, 5.2));
    pct = Math.min(99.5, pct);
    const off = s0.C * (1 - pct / 100);
    s0.ringA.style.strokeDasharray = String(s0.C);
    s0.ringA.style.strokeDashoffset = String(off);
    s0.ringR.style.strokeDasharray = String(s0.C);
    s0.ringR.style.strokeDashoffset = String(off);
    const redK = ease.outCubic(prog(t, 2.0, 4.0));
    s0.ringR.style.opacity = redK;
    s0.ringA.style.opacity = 1 - redK * 0.8;
    s0.used.textContent = pct >= 99 ? pct.toFixed(1) : String(Math.round(pct));
    s0.free.textContent = Math.max(0.1, 240 * (1 - pct / 100)).toFixed(1);

    // gauge container enter + heartbeat
    const gk = ease.outCubic(prog(t, 0.08, 0.72));
    const pulse = 1 + 0.035 * Math.sin(Math.PI * prog(t, 3.95, 4.7));
    s0.gauge.style.opacity = clamp(prog(t, 0.05, 0.45));
    s0.gauge.style.transform = `scale(${lerp(0.84, 1, gk) * pulse})`;
    s0.cap.style.opacity = clamp(prog(t, 0.55, 1.05)) * 0.95;

    // cards
    const times = [2.02, 2.72, 3.36];
    s0.cards.forEach((c, i) => {
      const k = prog(t, times[i], times[i] + 0.52);
      const e = ease.outBack(k);
      const wob = t > 4.45 && t < 5.35 ? Math.sin((t - 4.45) * 26 + i * 1.7) * 2.2 : 0;
      c.style.opacity = clamp(k * 2.4);
      c.style.transform = `translate(${(1 - e) * 190}px, ${wob}px) scale(${lerp(0.86, 1, e)})`;
    });

    // 先别急着删！
    const thIn = prog(t, 5.72, 6.12);
    const thOut = prog(t, 6.86, 7.12);
    const thE = ease.outBack(thIn);
    s0.throw.style.opacity = clamp(thIn * 2.5) * (1 - thOut);
    s0.throw.style.transform = `translate(${-thOut * 60}px, 0) scale(${lerp(0.7, 1, thE)})`;
    s0.throw.style.transformOrigin = '0 50%';
    const sl = ease.outCubic(prog(t, 6.02, 6.3));
    s0.slash.style.transform = `rotate(-45deg) scaleX(${sl})`;
    s0.slash.style.opacity = sl > 0 ? 1 : 0;

    // 文件不用删 / 换个地方放就行
    const l1k = prog(t, 7.02, 7.55);
    const l1e = ease.outBack(l1k);
    s0.l1.style.opacity = clamp(l1k * 2.2);
    s0.l1.style.transform = `translateY(${(1 - ease.outCubic(l1k)) * 44}px) scale(${lerp(0.8, 1, l1e)})`;
    s0.l1.style.transformOrigin = '0 60%';
    const l2k = prog(t, 8.18, 8.72);
    const l2e = ease.outCubic(l2k);
    s0.l2.style.opacity = clamp(l2k * 1.8);
    s0.l2.style.transform = `translateY(${(1 - l2e) * 44}px)`;
    const uk = ease.outCubic(prog(t, 8.72, 9.35));
    s0.underline.style.transform = `scaleX(${uk})`;
    s0.underline.style.opacity = 0.95;
  }

  // ================================================================ S1
  const s1 = {
    a: $('s1-a'), logo: $('s1-logo'), name: $('s1-name'), sub: $('s1-sub'), meta: $('s1-meta'),
    b: $('s1-b'), pre: $('s1-pre'), big: $('s1-big'), subq: $('s1-subq'), tags: $('s1-tags'), wave: $('s1-wave'),
  };
  const s1Chars = Array.from(s1.big.querySelectorAll('span'));
  const s1Tags = Array.from(s1.tags.querySelectorAll('span'));
  function seekS1(t) {
    // Phase A : brand
    const aOut = ease.inOutCubic(prog(t, 15.8, 16.32));
    s1.a.style.opacity = 1 - aOut;
    s1.a.style.transform = `translateY(${-aOut * 60}px) scale(${1 - aOut * 0.05})`;

    const lk = prog(t, 10.92, 11.55);
    const le = ease.outBack(lk);
    s1.logo.style.opacity = clamp(lk * 2.4);
    s1.logo.style.transform = `scale(${lerp(0.35, 1, le)}) rotate(${(1 - le) * -18}deg)`;

    const nk = prog(t, 11.08, 11.86);
    const ne = ease.outCubic(nk);
    s1.name.style.opacity = clamp(nk * 1.6);
    s1.name.style.transform = `translateY(${(1 - ne) * 52}px) scale(${lerp(0.94, 1, ne)})`;
    s1.name.style.letterSpacing = `${lerp(34, 6, ne).toFixed(2)}px`;

    rise(s1.sub, t, 12.55, 0.6, 30);
    rise(s1.meta, t, 14.0, 0.6, 22);

    // Phase B : quote
    const bIn = ease.outCubic(prog(t, 15.95, 16.5));
    s1.b.style.opacity = bIn;
    s1.b.style.transform = `scale(${lerp(0.97, 1, bIn) + 0.025 * prog(t, 16.5, 20.9)})`;

    rise(s1.pre, t, 15.95, 0.55, 26);

    const cTimes = [17.42, 17.56, 17.8, 17.98];
    s1Chars.forEach((c, i) => {
      const k = prog(t, cTimes[i], cTimes[i] + 0.55);
      const e = ease.outBack(k);
      c.style.opacity = clamp(k * 2.4);
      c.style.transform = `translateY(${(1 - e) * 80}px) scale(${lerp(0.3, 1, e)}) rotate(${(1 - e) * -8}deg)`;
    });
    rise(s1.subq, t, 18.48, 0.6, 34);
    s1Tags.forEach((s, i) => pop(s, t, 18.95 + i * 0.15, 0.5, 0.55, 0, 18));
    // wave
    s1.wave.style.opacity = clamp(prog(t, 18.6, 19.2)) * 0.9;
    s1.wave.style.strokeDashoffset = String(-(t * 90) % 44);
  }

  // ================================================================ S2
  const S2 = {
    left: { eyebrow: $('s2-eyebrow'), h2: $('s2-h2'), sub: $('s2-sub'), stat: $('s2-stat'), big: $('s2-big'), sp1: $('s2-sp1'), sp2: $('s2-sp2'), pill: $('s2-pill') },
    win: $('s2-win'), zoom: $('s2-zoom'),
    imgEmpty: $('s2-img-empty'), imgScan: $('s2-img-scan'), imgRes: $('s2-img-res'),
    hls: [$('s2-hl1'), $('s2-hl2'), $('s2-hl3'), $('s2-hl4')],
    tag: $('s2-tag'), cursor: $('s2-cursor'), ring: $('s2-ring'),
  };
  // zoom params (content coordinates inside 1262 x 788.75 window)
  const S2_M = { x: 1262 / 2, y: 788.75 / 2 };
  const S2_F = { x: 832 * (1262 / 1440), y: 490 * (1262 / 1440) };
  const S2_CLICK = { x: 618 + 832 * (1262 / 1440), y: 162 + 468 * (1262 / 1440) };
  ringAt(S2.ring, S2_CLICK.x, S2_CLICK.y);

  function seekS2(t) {
    rise(S2.left.eyebrow, t, 20.98, 0.5, 22);
    rise(S2.left.h2, t, 21.34, 0.6, 50);
    rise(S2.left.sub, t, 22.72, 0.6, 34);
    rise(S2.left.pill, t, 23.15, 0.55, 24);

    // window entrance
    const wk = prog(t, 20.85, 21.78);
    const we = ease.outCubic(wk);
    const floatY = Math.sin(t * 0.9) * 2.5;
    S2.win.style.opacity = clamp(wk * 1.5);
    S2.win.style.transform = `translate(${(1 - we) * 190}px, ${(1 - we) * 30 + floatY}px) scale(${lerp(0.92, 1, we)})`;

    // image crossfades
    S2.imgEmpty.style.opacity = 1 - prog(t, 22.36, 22.58);
    S2.imgScan.style.opacity = prog(t, 22.36, 22.58) * (1 - prog(t, 24.5, 24.74));
    S2.imgRes.style.opacity = prog(t, 24.5, 24.74);

    // tag: scanning chip then auto-identify chip
    const scanK = prog(t, 22.5, 22.8) * (1 - prog(t, 24.3, 24.5));
    const autoK = prog(t, 30.12, 30.42) * (1 - prog(t, 31.5, 31.72));
    if (scanK > 0.001) {
      S2.tag.textContent = '解析 $MFT  →  构建目录树';
      S2.tag.style.opacity = scanK;
      S2.tag.style.transform = `translate(${650}px, ${(1 - scanK) * -14 + 118}px)`;
      S2.tag.style.background = 'rgba(11, 26, 48, .88)';
      S2.tag.style.boxShadow = '0 16px 34px rgba(0, 0, 0, .3)';
    } else {
      S2.tag.textContent = '✦ 自动识别 4 个大目录';
      S2.tag.style.opacity = autoK;
      S2.tag.style.transform = `translate(${534}px, ${(1 - autoK) * -14 + 120}px)`;
      S2.tag.style.background = 'linear-gradient(135deg, #147ef5, #2aa9ec)';
      S2.tag.style.boxShadow = '0 16px 34px rgba(20, 126, 245, .4)';
    }

    // cursor
    const cIn = prog(t, 21.78, 21.98);
    const cOut = prog(t, 22.95, 23.2);
    const mv = ease.inOutCubic(prog(t, 21.82, 22.24));
    const cx = lerp(1530, S2_CLICK.x, mv);
    const cy = lerp(790, S2_CLICK.y, mv);
    const press = t >= 22.3 && t < 22.44 ? Math.sin(Math.PI * prog(t, 22.3, 22.44)) : 0;
    placeCursor(S2.cursor, cx, cy, press);
    S2.cursor.style.opacity = clamp(cIn) * (1 - cOut);
    clickFx(S2.ring, t, 22.3);

    // 2x stat
    const sk = prog(t, 26.22, 26.78);
    const se = ease.outBack(sk);
    S2.left.stat.style.opacity = clamp(sk * 2.4);
    S2.left.stat.style.transform = `translateY(${(1 - ease.outCubic(sk)) * 40}px) scale(${lerp(0.6, 1, se)})`;
    S2.left.stat.style.transformOrigin = '0 80%';
    const spK = prog(t, 26.4, 26.9) * (1 - prog(t, 28.3, 28.8));
    S2.left.sp1.style.opacity = spK * 0.8;
    S2.left.sp2.style.opacity = spK * 0.55;
    S2.left.sp1.style.transform = `translateX(${240 + Math.sin(t * 4) * 10}px) scaleX(${lerp(0.4, 1, spK)})`;
    S2.left.sp2.style.transform = `translateX(${300 + Math.sin(t * 4 + 1.4) * 8}px) scaleX(${lerp(0.4, 1, spK)})`;

    // camera zoom into recommended panel
    const S2_MAX = 1.24;
    let zs = 1;
    if (t < 28.1) zs = lerp(1, S2_MAX, ease.inOutCubic(prog(t, 27.6, 28.1)));
    else if (t < 31.5) zs = S2_MAX;
    else zs = lerp(S2_MAX, 1, ease.inOutCubic(prog(t, 31.5, 31.95)));
    const z = zoomT(zs, S2_MAX, S2_F, S2_M);
    S2.zoom.style.transform = `translate(${z.tx}px, ${z.ty}px) scale(${z.s})`;

    // highlight boxes
    const hTimes = [27.95, 28.55, 29.12, 29.42];
    S2.hls.forEach((h, i) => {
      const k = prog(t, hTimes[i], hTimes[i] + 0.26);
      const out = prog(t, 31.55, 31.8);
      h.style.opacity = k * (1 - out);
      const pulse = 1 + 0.012 * Math.sin((t - hTimes[i]) * 7);
      h.style.transform = `scale(${lerp(0.97, 1, ease.outCubic(k)) * pulse})`;
      h.style.backgroundColor = `rgba(20, 126, 245, ${0.05 + 0.05 * (0.5 + 0.5 * Math.sin((t - hTimes[i]) * 5))})`;
    });
  }

  // ================================================================ S3
  const S3 = {
    left: { eyebrow: $('s3-eyebrow'), h2: $('s3-h2'), sub: $('s3-sub'), bs: [$('s3-b1'), $('s3-b2'), $('s3-b3'), $('s3-b4')] },
    win: $('s3-win'), zoom: $('s3-zoom'),
    imgs: {
      pre: $('s3-img-pre'), copying: $('s3-img-copying'), verifying: $('s3-img-verifying'),
      renaming: $('s3-img-renaming'), syncing: $('s3-img-syncing'), junction: $('s3-img-junction'),
      recording: $('s3-img-recording'), cleaning: $('s3-img-cleaning'),
    },
    precard: $('s3-precard'), trackglow: $('s3-trackglow'), shade: $('s3-shade'), power: $('s3-power'),
    bolt: $('s3-bolt'), recover: $('s3-recover'), steps: [$('s3-st1'), $('s3-st2'), $('s3-st3')], note: $('s3-note'),
    cursor: $('s3-cursor'), ring: $('s3-ring'),
  };
  const S3_M = { x: 1210 / 2, y: 873.9 / 2 };
  const K3 = 1210 / 1440;
  const S3_F_PRE = { x: 699.5, y: 431.1 };
  const S3_F_TRACK = { x: 695, y: 689 };
  function s3ZoomState(t) {
    if (t < 36.05) {
      return { s: lerp(1, 1.22, ease.inOutCubic(prog(t, 35.15, 35.65))), max: 1.22, f: S3_F_PRE };
    }
    if (t < 40.15) {
      return { s: lerp(1.22, 1, ease.inOutCubic(prog(t, 36.05, 36.5))), max: 1.22, f: S3_F_PRE };
    }
    if (t < 42.1) {
      return { s: lerp(1, 1.24, ease.inOutCubic(prog(t, 40.15, 40.65))), max: 1.24, f: S3_F_TRACK };
    }
    return { s: lerp(1.24, 1, ease.inOutCubic(prog(t, 42.1, 42.6))), max: 1.24, f: S3_F_TRACK };
  }
  // confirm button position at zoom s=1.22
  const S3_Z1 = zoomT(1.22, 1.22, S3_F_PRE, S3_M);
  const S3_BTN_CONTENT = { x: 338 * K3, y: 636 * K3 };
  const S3_CLICK = {
    x: 640 + S3_BTN_CONTENT.x * 1.22 + S3_Z1.tx,
    y: 118 + S3_BTN_CONTENT.y * 1.22 + S3_Z1.ty,
  };
  ringAt(S3.ring, S3_CLICK.x, S3_CLICK.y);

  function seekS3(t) {
    rise(S3.left.eyebrow, t, 32.65, 0.5, 22);
    rise(S3.left.h2, t, 33.02, 0.6, 50);
    rise(S3.left.sub, t, 33.5, 0.6, 30);
    const bTimes = [35.35, 36.9, 42.32, 44.82];
    S3.left.bs.forEach((b, i) => {
      const k = prog(t, bTimes[i], bTimes[i] + 0.5);
      const e = ease.outCubic(k);
      b.style.opacity = clamp(k * 1.5);
      b.style.transform = `translateX(${(1 - e) * -36}px)`;
    });

    // window entrance
    const wk = prog(t, 32.55, 33.45);
    const we = ease.outCubic(wk);
    const floatY = Math.sin(t * 0.9 + 0.6) * 2.5;
    S3.win.style.opacity = clamp(wk * 1.5);
    S3.win.style.transform = `translate(${(1 - we) * 190}px, ${(1 - we) * 30 + floatY}px) scale(${lerp(0.92, 1, we)})`;

    // images crossfade
    const seq = [
      ['copying', 36.08, 37.76],
      ['verifying', 37.76, 38.46],
      ['renaming', 38.46, 39.02],
      ['syncing', 39.02, 39.28],
      ['junction', 39.28, 39.92],
      ['recording', 39.92, 40.14],
      ['cleaning', 40.14, Infinity],
    ];
    S3.imgs.pre.style.opacity = 1 - prog(t, 36.08, 36.28);
    for (const [key, a, b] of seq) {
      const inK = prog(t, a, a + 0.14);
      const outK = b === Infinity ? 0 : prog(t, b, b + 0.14);
      S3.imgs[key].style.opacity = inK * (1 - outK);
    }

    // camera
    const z = s3ZoomState(t);
    const zt = zoomT(z.s, z.max, z.f, S3_M);
    S3.zoom.style.transform = `translate(${zt.tx}px, ${zt.ty}px) scale(${zt.s})`;

    // precheck highlight
    const pk = prog(t, 35.45, 35.85) * (1 - prog(t, 36.0, 36.25));
    S3.precard.style.opacity = pk;
    // track highlight
    const tk = prog(t, 40.4, 40.8) * (1 - prog(t, 42.05, 42.3));
    S3.trackglow.style.opacity = tk;

    // cursor
    const cIn = prog(t, 33.85, 34.05);
    const cOut = prog(t, 36.3, 36.55);
    const mv = ease.inOutCubic(prog(t, 34.55, 35.9));
    setS3Cursor(t, mv, cIn, cOut);

    // power cut overlay
    const noteK = prog(t, 40.55, 41.0) * (1 - prog(t, 42.08, 42.3));
    const noteE = ease.outCubic(prog(t, 40.55, 41.0));
    S3.note.style.opacity = noteK;
    S3.note.style.transform = `translateY(${(1 - noteE) * 30}px) scale(${lerp(0.94, 1, ease.outBack(prog(t, 40.55, 41.05)))})`;

    const shadeK = prog(t, 42.22, 42.4) * (1 - prog(t, 43.45, 43.75));
    S3.shade.style.opacity = shadeK;
    const pIn = prog(t, 42.25, 42.5);
    const pOut = prog(t, 43.4, 43.62);
    S3.power.style.opacity = pIn * (1 - pOut);
    const pe = ease.outBack(pIn);
    S3.bolt.style.transform = `scale(${lerp(0.3, 1, pe)}) rotate(${Math.sin(t * 30) * (pIn < 1 ? 3 : 0)}deg)`;
    S3.power.style.transform = `scale(${1 - pOut * 0.04})`;

    // recovery card
    const rIn = prog(t, 43.55, 44.05);
    const rOut = prog(t, 46.35, 46.75);
    const re = ease.outCubic(rIn);
    S3.recover.style.opacity = clamp(rIn * 1.5) * (1 - rOut);
    S3.recover.style.transform = `translateY(${(1 - re) * 40}px) scale(${lerp(0.94, 1, re)})`;
    const stTimes = [43.62, 44.35, 45.05];
    S3.steps.forEach((s, i) => {
      const k = prog(t, stTimes[i], stTimes[i] + 0.4);
      const e = ease.outCubic(k);
      s.style.opacity = clamp(k * 1.6);
      s.style.transform = `translateX(${(1 - e) * 26}px)`;
    });
  }
  function setS3Cursor(t, mv, cIn, cOut) {
    // start point (stage) -> click point while the camera zooms (35.15..35.65) to s=1.22
    const start = { x: 1180, y: 860 };
    const zs = s3ZoomState(Math.min(t, 36.0)).s;
    const zt = zoomT(zs, 1.22, S3_F_PRE, S3_M);
    const target = {
      x: 640 + S3_BTN_CONTENT.x * zs + zt.tx,
      y: 118 + S3_BTN_CONTENT.y * zs + zt.ty,
    };
    const cx = lerp(start.x, target.x, mv);
    const cy = lerp(start.y, target.y, mv);
    const press = t >= 35.96 && t < 36.1 ? Math.sin(Math.PI * prog(t, 35.96, 36.1)) : 0;
    placeCursor(S3.cursor, cx, cy, press);
    S3.cursor.style.opacity = clamp(cIn) * (1 - cOut);
    clickFx(S3.ring, t, 35.96);
  }

  // ================================================================ S4
  const S4 = {
    head: $('s4a-head'), h2: $('s4a-h2'),
    left: $('s4-left'), right: $('s4-right'), badgeJ: $('s4-badge-junction'), badgeApp: $('s4-badge-app'),
    badgeRepo: $('s4-badge-repo'), lineBase: $('s4-line-base'), lineFlow: $('s4-line-flow'), arrow: $('s4-arrow'),
    pill: $('s4-pill'), nosense: $('s4-nosense'), pkts: [$('s4-pkt1'), $('s4-pkt2'), $('s4-pkt3')],
    repos: $('s4-repos'), repoChips: [$('s4-repo1'), $('s4-repo2'), $('s4-repo3'), $('s4-repo4')],
    light: $('s4-light'), eyebrow: $('s4b-eyebrow'), h2b: $('s4b-h2'), sub: $('s4b-sub'),
    points: [$('s4b-p1'), $('s4b-p2')], win: $('s4b-win'), ring: $('s4b-ring'), cursor: $('s4b-cursor'),
  };
  const S4B_RING = { x: 959, y: 235 };
  const S4B_CLICK = { x: 700 + S4B_RING.x, y: 196 + S4B_RING.y };
  function seekS4(t) {
    rise(S4.head.children[0], t, 46.95, 0.5, 22);
    rise(S4.h2, t, 47.35, 0.6, 42);

    // boxes
    pop(S4.left, t, 48.35, 0.6, 0.9, 0, 36);
    pop(S4.right, t, 49.05, 0.6, 0.9, 0, 36);
    // connector draw-in
    const lk = ease.outCubic(prog(t, 48.85, 49.45));
    S4.lineBase.style.opacity = lk * 0.9;
    S4.lineFlow.style.opacity = prog(t, 49.25, 49.7);
    S4.lineFlow.style.strokeDashoffset = String(-((t * 96) % 40));
    S4.arrow.style.opacity = prog(t, 49.32, 49.62);
    S4.lineBase.style.strokeDasharray = '300';
    S4.lineBase.style.strokeDashoffset = String(300 * (1 - lk));

    pop(S4.badgeJ, t, 49.62, 0.5, 0.5, 0, 10);
    pop(S4.pill, t, 49.66, 0.5, 0.55, 0, 14);
    pop(S4.badgeApp, t, 50.58, 0.5, 0.6, 0, 8);
    pop(S4.badgeRepo, t, 49.4, 0.5, 0.6, 0, 8);
    pop(S4.nosense, t, 51.98, 0.5, 0.55, 0, 14);

    // packets shuttling along the junction
    const pStart = 50.9;
    S4.pkts.forEach((pk, i) => {
      const period = 1.5;
      const phase = ((t - pStart) / period + i / 3) % 1;
      const active = t > pStart && t < 55.0;
      const dir = i === 2 ? -1 : 1;
      let px;
      if (dir === 1) px = lerp(822, 1098, phase);
      else px = lerp(1098, 822, phase);
      const py = 534 + Math.sin(phase * Math.PI * 2 + i) * 0;
      const edgeFade = Math.sin(Math.PI * clamp(phase)) ** 0.6;
      pk.style.opacity = active ? edgeFade : 0;
      pk.style.transform = `translate(${px}px, ${py}px)`;
    });

    // repository chips
    rise(S4.repos.children[0], t, 53.4, 0.45, 18);
    S4.repoChips.forEach((c, i) => pop(c, t, 53.66 + i * 0.22, 0.45, 0.6, 0, 14));

    // ---- light part (links) ----
    const lightK = ease.inOutCubic(prog(t, 55.15, 55.6));
    S4.light.style.opacity = lightK;
    if (lightK > 0) {
      rise(S4.eyebrow, t, 55.3, 0.5, 22);
      rise(S4.h2b, t, 55.5, 0.55, 44);
      rise(S4.sub, t, 55.78, 0.55, 30);
      S4.points.forEach((p, i) => rise(p, t, 56.05 + i * 0.16, 0.5, 22));

      const wk = prog(t, 55.25, 56.0);
      const we = ease.outCubic(wk);
      const fl = Math.sin(t * 0.9 + 1.2) * 2.5;
      S4.win.style.opacity = clamp(wk * 1.6);
      S4.win.style.transform = `translate(${(1 - we) * 120}px, ${(1 - we) * 40 + fl}px) scale(${lerp(0.94, 1, we)})`;

      // restore ring + cursor
      const rk = prog(t, 55.85, 56.12) * (1 - prog(t, 57.0, 57.3));
      const pulse = 1 + 0.07 * Math.sin((t - 55.85) * 9) * rk;
      S4.ring.style.opacity = rk;
      S4.ring.style.transform = `scale(${lerp(0.6, 1, ease.outBack(prog(t, 55.85, 56.15))) * pulse})`;

      const cIn = prog(t, 55.7, 55.9);
      const mv = ease.inOutCubic(prog(t, 55.7, 56.02));
      const cx = lerp(S4B_CLICK.x + 120, S4B_CLICK.x, mv);
      const cy = lerp(S4B_CLICK.y + 90, S4B_CLICK.y, mv);
      const press = t >= 56.06 && t < 56.2 ? Math.sin(Math.PI * prog(t, 56.06, 56.2)) : 0;
      placeCursor(S4.cursor, cx, cy, press);
      S4.cursor.style.opacity = clamp(cIn) * (1 - prog(t, 56.5, 56.8));
    }
  }

  // ================================================================ S5
  const S5 = {
    eyebrow: $('s5-eyebrow'), h2: $('s5-h2'), trust: $('s5-trust'), update: $('s5-update'),
    stack: $('s5-stack'), chips: Array.from($('s5-stack').querySelectorAll('span')),
    cards: [$('s5-card1'), $('s5-card2'), $('s5-card3')],
  };
  function seekS5(t) {
    rise(S5.eyebrow, t, 58.4, 0.5, 22);
    rise(S5.h2, t, 58.78, 0.6, 50);
    const cTimes = [58.78, 59.5, 60.18];
    S5.cards.forEach((c, i) => slideInX(c, t, cTimes[i], 0.6, 150, 0, 0.96));

    pop(S5.trust, t, 62.2, 0.6, 0.82, 0, 20);
    rise(S5.update, t, 64.34, 0.55, 26);
    S5.chips.forEach((c, i) => pop(c, t, 64.86 + i * 0.11, 0.45, 0.6, 0, 12));
  }

  // ================================================================ S6
  const S6 = {
    icon: $('s6-icon'), name: $('s6-name'), quote: $('s6-quote'), sub: $('s6-sub'),
    cta: $('s6-cta'), chips: Array.from($('s6-chips').querySelectorAll('span')), ver: $('s6-ver'),
  };
  const s6Chars = Array.from(S6.quote.querySelectorAll('span'));
  function seekS6(t) {
    const ik = prog(t, 67.28, 67.9);
    const ie = ease.outBack(ik);
    S6.icon.style.opacity = clamp(ik * 2.4);
    S6.icon.style.transform = `translateY(${Math.sin(t * 1.1) * 5}px) scale(${lerp(0.3, 1, ie)}) rotate(${(1 - ie) * -20}deg)`;

    const nk = prog(t, 67.32, 68.02);
    const ne = ease.outCubic(nk);
    S6.name.style.opacity = clamp(nk * 1.6);
    S6.name.style.transform = `translateY(${(1 - ne) * 50}px) scale(${lerp(0.94, 1, ne)})`;
    S6.name.style.letterSpacing = `${lerp(30, 8, ne).toFixed(2)}px`;

    const cTimes = [68.82, 68.98, 69.2, 69.38];
    s6Chars.forEach((c, i) => {
      const k = prog(t, cTimes[i], cTimes[i] + 0.55);
      const e = ease.outBack(k);
      c.style.opacity = clamp(k * 2.4);
      c.style.transform = `translateY(${(1 - e) * 70}px) scale(${lerp(0.3, 1, e)})`;
    });

    rise(S6.sub, t, 69.9, 0.6, 34);
    S6.chips.forEach((c, i) => pop(c, t, 72.52 + i * 0.28, 0.5, 0.55, 0, 14));
    const ck = prog(t, 73.55, 74.15);
    const ce = ease.outBack(ck);
    S6.cta.style.opacity = clamp(ck * 2.4);
    const glow = 0.5 + 0.5 * Math.sin((t - 73.6) * 2.6);
    S6.cta.style.transform = `translateY(${(1 - ease.outCubic(ck)) * 30}px) scale(${lerp(0.7, 1, ce) * (1 + 0.012 * glow * (t > 74.2 ? 1 : 0))})`;
    S6.cta.style.boxShadow = `0 24px 56px rgba(0,0,0,.4), 0 0 ${36 + glow * 22}px rgba(40, 140, 255, ${0.18 + glow * 0.2})`;
    S6.ver.style.opacity = clamp(prog(t, 74.3, 75.0)) * 0.9;
  }

  // ---------------------------------------------------------------- master seek
  const sceneEls = T.scenes.map((sc) => ({ ...sc, el: $(sc.id) }));
  const vignette = $('vignette');
  const blackout = $('blackout');

  function seek(t) {
    t = clamp(t, 0, T.end);
    // scene visibility
    for (let i = 0; i < sceneEls.length; i++) {
      const sc = sceneEls[i];
      let opIn, opOut;
      if (i === 0) opIn = prog(t, 0.0, 0.45); else opIn = prog(t, sc.s - 0.22, sc.s + 0.34);
      if (i === sceneEls.length - 1) opOut = 1; else opOut = 1 - prog(t, sc.e - 0.34, sc.e + 0.22);
      const o = Math.min(opIn, opOut);
      sc.el.style.opacity = o.toFixed(4);
      sc.el.style.visibility = o > 0.0005 ? 'visible' : 'hidden';
    }
    if (t > -0.1 && t < 11.2) seekS0(t);
    if (t > 10.2 && t < 21.4) seekS1(t);
    if (t > 20.4 && t < 33.1) seekS2(t);
    if (t > 32.1 && t < 47.4) seekS3(t);
    if (t > 46.4 && t < 58.8) seekS4(t);
    if (t > 57.8 && t < 67.4) seekS5(t);
    if (t > 66.4) seekS6(t);

    drawParticles(t);
    drawRibbons(t);

    // vignette: dark scenes only
    let vig = 0;
    vig = Math.max(vig, 0.7 * (1 - prog(t, 10.3, 10.9)));
    vig = Math.max(vig, 0.6 * prog(t, 10.7, 11.2) * (1 - prog(t, 20.6, 21.1)));
    vig = Math.max(vig, 0.6 * prog(t, 46.7, 47.2) * (1 - prog(t, 55.2, 55.7)));
    vig = Math.max(vig, 0.6 * prog(t, 66.8, 67.3));
    vignette.style.opacity = vig.toFixed(3);

    // fade in from black, fade out at the end
    let bo = 1 - ease.outCubic(prog(t, 0.0, 0.55));
    bo = Math.max(bo, ease.inOutCubic(prog(t, 78.02, 78.8)));
    blackout.style.opacity = bo.toFixed(3);
  }

  window.__seek = seek;
  window.__T = T;

  // wait images
  const imgs = Array.from(document.images);
  const allImgs = imgs.map((im) => (im.complete && im.naturalWidth > 0)
    ? Promise.resolve()
    : new Promise((res) => { im.addEventListener('load', res, { once: true }); im.addEventListener('error', res, { once: true }); }));
  Promise.all(allImgs).then(() => {
    if (document.fonts && document.fonts.ready) {
      document.fonts.ready.then(() => finalize());
    } else finalize();
  });
  function finalize() {
    const q = new URLSearchParams(location.search);
    const t0 = q.has('t') ? parseFloat(q.get('t')) : 0;
    seek(t0);
    window.__ready = true;
  }
})();
