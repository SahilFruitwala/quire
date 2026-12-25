(function () {
  var root = document.documentElement;
  var reduce = window.matchMedia && window.matchMedia("(prefers-reduced-motion: reduce)").matches;
  root.classList.add("js");
  var $ = function (s, c) { return (c || document).querySelector(s); };
  var $$ = function (s, c) { return Array.prototype.slice.call((c || document).querySelectorAll(s)); };
  var clamp = function (v, a, b) { return Math.min(b, Math.max(a, v)); };
  var params = new URLSearchParams(location.search);
  var os = params.get("os") === "linux" ? "linux" : "m2";
  $$("[data-count-m2]").forEach(function (el) {
    el.dataset.count = os === "linux" ? el.dataset.countLinux : el.dataset.countM2;
  });
  $$("[data-os]").forEach(function (el) {
    el.hidden = el.getAttribute("data-os") !== os;
  });

  var gathering = $("#gathering");
  var folio = $("#folio");
  var folioNote = $("#folio-note");
  var notes = {
    stack: "Merge keeps bookmarks, links, form fields and tagging.",
    split: "Any page range becomes its own file, in milliseconds.",
    turn: "Put pages in any order and turn them in 90° steps.",
    squeeze: "Lossless repacking, JPEG recompression and font subsetting, on a worker pool."
  };
  if (gathering && folio) {
    function setMode(mode) {
      gathering.dataset.mode = mode;
      $$("button", folio).forEach(function (b) {
        var on = b.dataset.mode === mode;
        b.setAttribute("aria-selected", String(on));
        b.tabIndex = on ? 0 : -1;
      });
      if (folioNote) folioNote.textContent = notes[mode] || "";
    }
    folio.addEventListener("click", function (e) {
      var b = e.target.closest("button");
      if (!b) return;
      setMode(b.dataset.mode);
    });
    folio.addEventListener("keydown", function (e) {
      if (e.key !== "ArrowRight" && e.key !== "ArrowLeft" && e.key !== "ArrowDown" && e.key !== "ArrowUp") return;
      var btns = $$("button", folio);
      var i = btns.findIndex(function (b) { return b.getAttribute("aria-selected") === "true"; });
      if (i < 0) return;
      e.preventDefault();
      var dir = (e.key === "ArrowRight" || e.key === "ArrowDown") ? 1 : -1;
      var next = btns[(i + dir + btns.length) % btns.length];
      setMode(next.dataset.mode);
      next.focus();
    });
    setMode(gathering.dataset.mode || "stack");
  }

  var progress = $("#progress");
  var docH = 1;
  function measure() {
    docH = Math.max(1, document.documentElement.scrollHeight - window.innerHeight);
  }
  var ticking = false;
  function onScroll() {
    if (!progress) return;
    if (ticking) return;
    ticking = true;
    requestAnimationFrame(function () {
      ticking = false;
      var y = window.scrollY, f = clamp(y / docH, 0, 1);
      if (docH - y <= 4) f = 1;
      progress.style.transform = "scaleX(" + f + ")";
    });
  }
  window.addEventListener("scroll", onScroll, { passive: true });
  window.addEventListener("resize", function () { measure(); onScroll(); });
  window.addEventListener("load", function () { measure(); onScroll(); });
  measure();
  onScroll();

  function countUp(el) {
    var end = parseFloat(el.dataset.count), dec = +el.dataset.dec || 0;
    var fmt = function (v) { return dec ? v.toFixed(dec) : Math.round(v).toLocaleString("en-US"); };
    if (reduce) { el.textContent = fmt(end); return; }
    var t0 = null, dur = 900;
    (function step(ts) {
      if (t0 === null) t0 = ts;
      var t = clamp((ts - t0) / dur, 0, 1), e = 1 - Math.pow(1 - t, 3);
      el.textContent = fmt(end * e);
      if (t < 1) requestAnimationFrame(step);
    })(performance.now());
  }
  $$("[data-count]").forEach(function (el) { el.textContent = el.dataset.dec ? (0).toFixed(+el.dataset.dec) : "0"; });
  var io = "IntersectionObserver" in window ? new IntersectionObserver(function (entries) {
    entries.forEach(function (en) {
      if (!en.isIntersecting) return;
      var el = en.target;
      io.unobserve(el);
      $$("[data-count]", el).forEach(countUp);
      if (el.hasAttribute("data-count")) countUp(el);
    });
  }, { threshold: .2 }) : null;
  $$(".mast li, .size").forEach(function (el) { if (io) io.observe(el); });
  if (!io) $$("[data-count]").forEach(function (el) { el.textContent = el.dataset.count; });

  var sizeBox = $("#size");
  function fillSize() {
    $$(".size-fill", sizeBox).forEach(function (f) {
      f.style.transform = "scaleX(" + (Number(f.dataset.w) / 100) + ")";
    });
  }
  if (sizeBox) {
    if (io && !reduce) {
      new IntersectionObserver(function (en, o) { if (en[0].isIntersecting) { fillSize(); o.disconnect(); } }, { threshold: .4 }).observe(sizeBox);
    } else fillSize();
  }

  var links = $$('#navlinks a[href^="#"]'), map = {};
  links.forEach(function (a) { map[a.getAttribute("href").slice(1)] = a; });
  if ("IntersectionObserver" in window && links.length) {
    var so = new IntersectionObserver(function (entries) {
      entries.forEach(function (en) {
        if (!en.isIntersecting) return;
        links.forEach(function (a) { a.removeAttribute("aria-current"); });
        var a = map[en.target.id];
        if (a) a.setAttribute("aria-current", "true");
      });
    }, { rootMargin: "-40% 0px -50% 0px" });
    Object.keys(map).forEach(function (id) { var el = document.getElementById(id); if (el) so.observe(el); });
  }

  var TIMES = {
    m2: {
      typical: {
        note: "A 500-page text document, with the engine already running. Merge joins the file with itself; split cuts it into 50-page files; extract keeps the odd pages. Measured with Quire 1.39.4.",
        ops: { extract: [4.0, 1.9], split: [5.1, 3.2], merge: [28.9, 5.6] }, mem: null
      },
      large: {
        note: "A generated 258 MB, 500-page scan, each operation in a fresh process. MuPDF could not merge or split it: its WebAssembly memory ran out. Measured with Quire 1.39.4.",
        ops: { extract: [80, 31], resave: [81, 39], compress: [90, 75] },
        mem: { extract: [2207, 564], resave: [2124, 563], compress: [2125, 564] }
      }
    },
    linux: {
      typical: {
        note: "The same 500-page document on a 4-core linux-x64 cloud VM with Quire 1.41.11, engine already running. The ratio is the fair comparison.",
        ops: { extract: [11.7, 4.9], split: [13.0, 6.5], merge: [59.0, 10.3] }, mem: null
      },
      large: {
        note: "The same 258 MB, 500-page scan on linux-x64 with Quire 1.41.11, each operation in a fresh process. MuPDF could not merge or split it: its WebAssembly memory ran out.",
        ops: { extract: [521, 114], resave: [613, 206], compress: [591, 327] },
        mem: { extract: [1600, 274], resave: [1844, 426], compress: [2096, 677] }
      }
    }
  };
  var D = TIMES[os];
  var ds = D[params.get("case")] ? params.get("case") : "typical";
  var op = params.get("op") && D[ds].ops[params.get("op")] ? params.get("op") : "extract";
  var view = { all: 1, good: 1, tie: 1, warn: 1 }[params.get("view")] ? params.get("view") : "all";
  var raf = 0;
  var fm = $("#fm"), fq = $("#fq"), om = $("#om"), oq = $("#oq"), ratio = $("#ratio"), ratiotxt = $("#ratiotxt"), mem = $("#mem");
  if (!fm) return;
  var fmt = function (n) { return n < 10 ? n.toFixed(1) : Math.round(n).toLocaleString("en-US"); };

  function writeUrl() {
    var q = new URLSearchParams();
    if (os !== "m2") q.set("os", os);
    if (ds !== "typical") q.set("case", ds);
    if (op !== "extract") q.set("op", op);
    if (view !== "all") q.set("view", view);
    var qs = q.toString();
    var url = location.pathname + (qs ? "?" + qs : "") + location.hash;
    if (url !== location.pathname + location.search + location.hash) history.replaceState(null, "", url);
  }

  function applyOs() {
    D = TIMES[os];
    $$("[data-os]").forEach(function (el) {
      el.hidden = el.getAttribute("data-os") !== os;
    });
    $$("[data-count-m2]").forEach(function (el) {
      var n = os === "linux" ? el.dataset.countLinux : el.dataset.countM2;
      el.dataset.count = n;
      var dec = +el.dataset.dec || 0, v = parseFloat(n);
      el.textContent = dec ? v.toFixed(dec) : Math.round(v).toLocaleString("en-US");
    });
    setChecked($("#machine"), os);
    setChecked($("#machine-table"), os);
  }

  function setChecked(group, v) {
    $$("button", group).forEach(function (b) {
      var on = b.dataset.v === v;
      b.setAttribute("aria-checked", String(on));
      if (b.getAttribute("role") === "radio") b.tabIndex = on ? 0 : -1;
    });
  }
  function bindRadios(group, get, set) {
    if (!group) return;
    group.addEventListener("click", function (e) {
      var b = e.target.closest("button");
      if (!b || b.disabled) return;
      set(b.dataset.v);
    });
    group.addEventListener("keydown", function (e) {
      if (e.key !== "ArrowRight" && e.key !== "ArrowLeft" && e.key !== "ArrowDown" && e.key !== "ArrowUp") return;
      var btns = $$("button", group).filter(function (b) { return !b.disabled; });
      var i = btns.findIndex(function (b) { return b.dataset.v === get(); });
      if (i < 0) return;
      e.preventDefault();
      var dir = (e.key === "ArrowRight" || e.key === "ArrowDown") ? 1 : -1;
      var next = btns[(i + dir + btns.length) % btns.length];
      set(next.dataset.v);
      next.focus();
    });
  }
  function refreshOps() {
    $$("#ops button").forEach(function (b) { b.disabled = !D[ds].ops[b.dataset.v]; });
    if (!D[ds].ops[op]) op = "extract";
    setChecked($("#ops"), op);
  }
  function run() {
    cancelAnimationFrame(raf);
    var d = D[ds], pair = d.ops[op], m = pair[0], q = pair[1];
    $("#racenote").textContent = d.note;
    var share = Math.round(q / m * 100), x = m / q;
    var setScale = function (el, v) { el.style.transform = "scaleX(" + v + ")"; };
    var final = function () {
      setScale(fm, 1); setScale(fq, 1); om.textContent = fmt(m) + " ms"; oq.textContent = fmt(q) + " ms";
    };
    ratio.textContent = x >= 1 ? x.toFixed(1) + "× faster" : (1 / x).toFixed(1) + "× slower";
    ratiotxt.textContent = "Quire takes " + share + "% of MuPDF’s time (" + fmt(q) + " ms vs " + fmt(m) + " ms).";
    var mm = d.mem && d.mem[op];
    mem.hidden = !mm;
    if (mm) mem.innerHTML = "Peak memory: <b>" + fmt(mm[1]) + " MB</b> for Quire against <b>" + fmt(mm[0]) + " MB</b> for MuPDF, " + (mm[0] / mm[1]).toFixed(1) + "× less.";
    if (reduce) { final(); return; }
    setScale(fm, 0); setScale(fq, 0); om.textContent = "0 ms"; oq.textContent = "0 ms";
    var top = Math.max(m, q), k = top / 2400, t0 = null;
    raf = requestAnimationFrame(function step(ts) {
      if (t0 === null) t0 = ts;
      var el = (ts - t0) * k;
      var a = clamp(el / m, 0, 1), b = clamp(el / q, 0, 1);
      setScale(fm, a); setScale(fq, b);
      om.textContent = fmt(Math.min(el, m)) + " ms"; oq.textContent = fmt(Math.min(el, q)) + " ms";
      if (a < 1 || b < 1) raf = requestAnimationFrame(step);
      else final();
    });
  }

  function rowKind(r) {
    return r.getAttribute("data-r-" + os) || r.dataset.r;
  }
  function applyFilter() {
    var rows = $$("#rows tr"), shown = 0;
    rows.forEach(function (r) {
      var show = view === "all" || rowKind(r) === view;
      r.hidden = !show;
      if (show) shown++;
    });
    var empty = $("#tableempty"), wrap = $("#tablewrap");
    if (empty) empty.hidden = shown > 0;
    if (wrap) wrap.classList.toggle("is-empty", shown === 0);
  }

  function setOs(v) {
    if (v !== "m2" && v !== "linux") return;
    os = v;
    applyOs();
    refreshOps();
    writeUrl();
    run();
    applyFilter();
  }
  bindRadios($("#machine"), function () { return os; }, setOs);
  bindRadios($("#machine-table"), function () { return os; }, setOs);
  bindRadios($("#dataset"), function () { return ds; }, function (v) { ds = v; setChecked($("#dataset"), ds); refreshOps(); writeUrl(); run(); });
  bindRadios($("#ops"), function () { return op; }, function (v) { op = v; setChecked($("#ops"), op); writeUrl(); run(); });
  bindRadios($("#filter"), function () { return view; }, function (v) { view = v; setChecked($("#filter"), view); applyFilter(); writeUrl(); });
  var replay = $("#replay");
  if (replay) replay.addEventListener("click", run);

  applyOs();
  setChecked($("#dataset"), ds);
  refreshOps();
  setChecked($("#filter"), view);
  applyFilter();
  writeUrl();

  var raceBox = $("#race"), started = false;
  if (raceBox && "IntersectionObserver" in window && !reduce) {
    new IntersectionObserver(function (en, o) { if (en[0].isIntersecting && !started) { started = true; run(); o.disconnect(); } }, { threshold: .45 }).observe(raceBox);
  } else run();
})();
