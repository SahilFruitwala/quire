(function () {
  var root = document.documentElement;
  var reduce = window.matchMedia && window.matchMedia("(prefers-reduced-motion: reduce)").matches;
  root.classList.add("js");
  var $ = function (s, c) { return (c || document).querySelector(s); };
  var $$ = function (s, c) { return Array.prototype.slice.call((c || document).querySelectorAll(s)); };
  var clamp = function (v, a, b) { return Math.min(b, Math.max(a, v)); };
  var lerp = function (a, b, t) { return a + (b - a) * t; };
  var ease = function (t) { return t * t * (3 - 2 * t); };

  /* ---------- pinned story: eight pages, five states ---------- */
  var N = 8, pile = $("#pile"), sheets = [];
  for (var i = 0; i < N; i++) {
    var s = document.createElement("div");
    s.className = "sheet";
    s.innerHTML = "<i></i><i></i><i></i><i></i><i></i><i></i><i></i><b>" + (i + 1) + "</b>";
    pile.appendChild(s); sheets.push(s);
  }
  var perm = [3, 0, 2, 1, 7, 4, 6, 5];
  function state(k, i, u) {
    var c = i - 3.5;
    switch (k) {
      case 0: return [i * 1.6 * u, -i * 2.6 * u, 0, 1];
      case 1: return [c * 34 * u, Math.abs(c) * 7 * u, c * 7, 1];
      case 2: var g = i < 4 ? -1 : 1, q = i % 4; return [g * 150 * u + (q - 1.5) * 2 * u, -q * 3.2 * u, g * -3, 1];
      case 3: return [(perm[i] - 3.5) * 50 * u, 0, i % 2 ? 90 : 0, .78];
      default: return [i * 1.1 * u, -i * 1.6 * u, 0, .55];
    }
  }
  var story = $("#story"), stage = $("#stage"), intro = $("#intro"), beats = $$(".beat"), railBtns = $$("#rail button"), hint = $("#hint"), progress = $("#progress");
  var current = -1;

  function paint(p) {
    var u = clamp(stage.clientWidth / 760, .55, 1.1);
    var pos = clamp(p, 0, 1) * 4, k = Math.min(3, Math.floor(pos)), t = ease(pos - k);
    if (reduce) { k = 0; t = 0; }
    for (var i = 0; i < N; i++) {
      var a = state(k, i, u), b = state(k + 1, i, u);
      sheets[i].style.transform = "translate3d(" + lerp(a[0], b[0], t) + "px," + lerp(a[1], b[1], t) + "px,0) rotate(" + lerp(a[2], b[2], t) + "deg) scale(" + lerp(a[3], b[3], t) + ")";
      sheets[i].style.zIndex = i;
    }
    var fade = reduce ? 1 : clamp(1 - p / .09, 0, 1);
    intro.style.opacity = fade; intro.style.transform = "translateY(" + (-(1 - fade) * 36) + "px)";
    intro.style.pointerEvents = fade < .3 ? "none" : "auto";
    pile.style.opacity = reduce ? 1 : clamp(1 - fade * 1.15, 0, 1);
    hint.style.opacity = p < .03 ? 1 : 0;
    var idx = p < .09 ? 0 : Math.min(4, Math.max(1, Math.round(pos + .0001)));
    if (reduce) idx = 0;
    if (idx !== current) {
      current = idx;
      beats.forEach(function (el) { el.classList.toggle("on", +el.dataset.beat === idx); });
      railBtns.forEach(function (b2) { if (+b2.dataset.go === idx) b2.setAttribute("aria-current", "true"); else b2.removeAttribute("aria-current"); });
    }
  }
  function storyProgress() {
    var r = story.getBoundingClientRect(), span = story.offsetHeight - stage.offsetHeight;
    return clamp((-r.top + 48) / span, 0, 1);
  }
  railBtns.forEach(function (btn) {
    btn.addEventListener("click", function () {
      var k = +btn.dataset.go, span = story.offsetHeight - stage.offsetHeight;
      var target = k === 0 ? 0 : (k * .25 - .02) * span;
      window.scrollTo({ top: story.getBoundingClientRect().top + window.scrollY - 48 + target + 2, behavior: reduce ? "auto" : "smooth" });
    });
  });
  if (reduce) { story.style.height = "auto"; stage.style.position = "relative"; stage.style.minHeight = "640px"; }

  /* ---------- scroll loop: story, nav progress ---------- */
  var ticking = false;
  function onScroll() {
    if (ticking) return; ticking = true;
    requestAnimationFrame(function () {
      ticking = false;
      paint(storyProgress());
      var h = document.documentElement.scrollHeight - window.innerHeight;
      var y = window.scrollY, f = h > 0 ? clamp(y / h, 0, 1) : 0;
      if (h - y <= 4) f = 1;
      progress.style.transform = "scaleX(" + f + ")";
    });
  }
  window.addEventListener("scroll", onScroll, { passive: true });
  window.addEventListener("resize", onScroll);
  window.addEventListener("load", onScroll);
  if (window.ResizeObserver) new ResizeObserver(onScroll).observe(document.body);
  paint(0); onScroll();

  /* ---------- reveal, counters, size bars ---------- */
  function countUp(el) {
    var end = parseFloat(el.dataset.count), dec = +el.dataset.dec || 0;
    var fmt = function (v) { return dec ? v.toFixed(dec) : Math.round(v).toLocaleString("en-US"); };
    if (reduce) { el.textContent = fmt(end); return; }
    var t0 = null, dur = 1400;
    (function step(ts) {
      if (t0 === null) t0 = ts;
      var t = clamp((ts - t0) / dur, 0, 1), e = 1 - Math.pow(1 - t, 4);
      el.textContent = fmt(end * e);
      if (t < 1) requestAnimationFrame(step);
    })(performance.now());
  }
  $$("[data-count]").forEach(function (el) { el.textContent = el.dataset.dec ? (0).toFixed(+el.dataset.dec) : "0"; });
  var io = "IntersectionObserver" in window ? new IntersectionObserver(function (entries) {
    entries.forEach(function (en) {
      if (!en.isIntersecting) return;
      var el = en.target; io.unobserve(el);
      if (el.classList.contains("rv")) el.classList.add("in");
      $$("[data-count]", el).forEach(countUp);
    });
  }, { threshold: .18, rootMargin: "0px 0px -6% 0px" }) : null;
  $$(".rv, .stat").forEach(function (el) { if (io) io.observe(el); else el.classList.add("in"); });
  if (!io) $$("[data-count]").forEach(function (el) { el.textContent = el.dataset.count; });
  var sizeBox = $("#size");
  function fillSize() { $$(".size-fill", sizeBox).forEach(function (f) { f.style.width = f.dataset.w + "%"; }); }
  if (io && !reduce) {
    new IntersectionObserver(function (en, o) { if (en[0].isIntersecting) { fillSize(); o.disconnect(); } }, { threshold: .4 }).observe(sizeBox);
  } else fillSize();

  /* ---------- nav: active section ---------- */
  var links = $$("#navlinks a"), map = {};
  links.forEach(function (a) { map[a.getAttribute("href").slice(1)] = a; });
  if ("IntersectionObserver" in window) {
    var so = new IntersectionObserver(function (entries) {
      entries.forEach(function (en) {
        if (!en.isIntersecting) return;
        links.forEach(function (a) { a.removeAttribute("aria-current"); });
        var a = map[en.target.id]; if (a) a.setAttribute("aria-current", "true");
      });
    }, { rootMargin: "-45% 0px -50% 0px" });
    Object.keys(map).forEach(function (id) { var el = document.getElementById(id); if (el) so.observe(el); });
    var numbers = document.getElementById("numbers"); if (numbers) so.observe(numbers);
  }

  /* ---------- interactive comparison (measured values, ms and MB) ---------- */
  var D = {
    typical: {
      note: "Average per file over 1,000 real-world PDFs from a public web crawl, with the engine already running (merge: the first 50 files into one).",
      ops: { extract: [5.06, 4.25], organize: [6.52, 5.24], split: [6.26, 21.01], merge: [225, 186] }, mem: null
    },
    large: {
      note: "A 272 MB, 85-page colour scan with the engine already running. MuPDF could not merge two copies: its WebAssembly memory ran out.",
      ops: { extract: [528, 288], organize: [1158, 536], split: [572, 470] },
      mem: { extract: [1732, 1358], organize: [2247, 1615], split: [1639, 1392] }
    }
  };
  var ds = "typical", op = "extract", raf = 0;
  var fm = $("#fm"), fq = $("#fq"), om = $("#om"), oq = $("#oq"), ratio = $("#ratio"), ratiotxt = $("#ratiotxt"), mem = $("#mem");
  var fmt = function (n) { return n < 10 ? n.toFixed(1) : Math.round(n).toLocaleString("en-US"); };

  function setPressed(group, v) { $$("button", group).forEach(function (b) { b.setAttribute("aria-pressed", String(b.dataset.v === v)); }); }
  function refreshOps() {
    $$("#ops button").forEach(function (b) { b.disabled = !D[ds].ops[b.dataset.v]; });
    if (!D[ds].ops[op]) op = "extract";
    setPressed($("#ops"), op);
  }
  function run() {
    cancelAnimationFrame(raf);
    var d = D[ds], pair = d.ops[op], m = pair[0], q = pair[1];
    $("#racenote").textContent = d.note;
    var share = Math.round(q / m * 100), x = m / q;
    var final = function () {
      fm.style.width = "100%"; fq.style.width = "100%"; om.textContent = fmt(m) + " ms"; oq.textContent = fmt(q) + " ms";
    };
    ratio.textContent = x >= 1 ? x.toFixed(1) + "× faster" : (1 / x).toFixed(1) + "× slower";
    ratiotxt.textContent = "Quire takes " + share + "% of MuPDF’s time (" + fmt(q) + " ms vs " + fmt(m) + " ms).";
    var mm = d.mem && d.mem[op];
    mem.hidden = !mm;
    if (mm) mem.innerHTML = "Peak memory: <b>" + fmt(mm[1]) + " MB</b> for Quire against <b>" + fmt(mm[0]) + " MB</b> for MuPDF, " + (mm[0] / mm[1]).toFixed(1) + "× less.";
    if (reduce) { final(); return; }
    fm.style.width = "0%"; fq.style.width = "0%"; om.textContent = "0 ms"; oq.textContent = "0 ms";
    var top = Math.max(m, q), k = top / 2800, t0 = null;   // the slower engine takes 2.8 s on screen
    raf = requestAnimationFrame(function step(ts) {
      if (t0 === null) t0 = ts;
      var el = (ts - t0) * k;                    // simulated ms elapsed
      var a = clamp(el / m, 0, 1), b = clamp(el / q, 0, 1);
      fm.style.width = a * 100 + "%"; fq.style.width = b * 100 + "%";
      om.textContent = fmt(Math.min(el, m)) + " ms"; oq.textContent = fmt(Math.min(el, q)) + " ms";
      if (a < 1 || b < 1) raf = requestAnimationFrame(step);
    });
  }
  $("#dataset").addEventListener("click", function (e) { var b = e.target.closest("button"); if (!b) return; ds = b.dataset.v; setPressed(this, ds); refreshOps(); run(); });
  $("#ops").addEventListener("click", function (e) { var b = e.target.closest("button"); if (!b || b.disabled) return; op = b.dataset.v; setPressed(this, op); run(); });
  $("#replay").addEventListener("click", run);
  refreshOps();
  var raceBox = $("#race"), started = false;
  if ("IntersectionObserver" in window && !reduce) {
    new IntersectionObserver(function (en, o) { if (en[0].isIntersecting && !started) { started = true; run(); o.disconnect(); } }, { threshold: .5 }).observe(raceBox);
  } else run();

  /* ---------- theme: auto, light, dark ---------- */
  var themeBtn = $("#theme"), modes = ["auto", "light", "dark"], names = { auto: "match system", light: "light", dark: "dark" };
  var mode = "auto";
  try { var saved = localStorage.getItem("quire-theme"); if (saved === "light" || saved === "dark") mode = saved; } catch (e) {}
  function applyTheme() {
    if (mode === "auto") root.removeAttribute("data-theme"); else root.setAttribute("data-theme", mode);
    var next = modes[(modes.indexOf(mode) + 1) % 3];
    themeBtn.setAttribute("data-mode", mode);
    themeBtn.setAttribute("title", "Theme: " + names[mode]);
    themeBtn.setAttribute("aria-label", "Theme: " + names[mode] + ". Switch to " + names[next] + ".");
  }
  themeBtn.addEventListener("click", function () {
    mode = modes[(modes.indexOf(mode) + 1) % 3];
    try { if (mode === "auto") localStorage.removeItem("quire-theme"); else localStorage.setItem("quire-theme", mode); } catch (e) {}
    applyTheme();
  });
  applyTheme();

  /* ---------- table filter ---------- */
  var rows = $$("#rows tr");
  $("#filter").addEventListener("click", function (e) {
    var b = e.target.closest("button"); if (!b) return;
    setPressed(this, b.dataset.v);
    var v = b.dataset.v, n = 0;
    rows.forEach(function (r) {
      var show = v === "all" || r.dataset.r === v;
      r.classList.toggle("gone", !show);
      r.classList.remove("pop");
      if (show) { void r.offsetWidth; r.style.setProperty("--i", n++); r.classList.add("pop"); }
    });
  });
})();
