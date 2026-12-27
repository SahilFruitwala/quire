/* Comparison page: the replay of measured times and the table filter. */
(function () {
  var reduce = matchMedia("(prefers-reduced-motion: reduce)").matches;
  // Milliseconds as [MuPDF, Quire], memory as peak MB in the same order.
  var TIMES = {
    typical: {
      note: "A 500-page text document, with the engine already running. Merge joins the file with itself; split cuts it into 50-page files; extract keeps the odd pages.",
      ops: { extract: [11.1, 4.4], split: [14.7, 7.5], merge: [70.3, 14.6] }
    },
    large: {
      note: "A generated 258 MB, 500-page scan, each operation in a fresh process. MuPDF could not merge or split it: its WebAssembly memory ran out.",
      ops: { extract: [655, 126], resave: [748, 266], compress: [702, 364] },
      mem: { extract: [1672, 273], resave: [2094, 415], compress: [2097, 418] }
    }
  };
  var $ = function (id) { return document.getElementById(id); };
  var params = new URLSearchParams(location.search);
  var pick = function (key, allowed, fallback) {
    return allowed.indexOf(params.get(key)) < 0 ? fallback : params.get(key);
  };
  var state = { case: pick("case", Object.keys(TIMES), "typical") };
  state.op = pick("op", Object.keys(TIMES[state.case].ops), "extract");
  state.view = pick("view", ["all", "good", "tie", "warn"], "all");
  var fmt = function (n) { return n < 100 ? n.toFixed(1) : Math.round(n).toLocaleString("en-US"); };
  var frame = 0;

  function writeUrl() {
    var q = new URLSearchParams();
    if (state.case !== "typical") q.set("case", state.case);
    if (state.op !== "extract") q.set("op", state.op);
    if (state.view !== "all") q.set("view", state.view);
    var qs = q.toString();
    history.replaceState(null, "", location.pathname + (qs ? "?" + qs : "") + location.hash);
  }

  function check(group, value) {
    group.querySelectorAll("button").forEach(function (b) {
      var on = b.dataset.v === value;
      b.setAttribute("aria-checked", String(on));
      b.tabIndex = on ? 0 : -1;
    });
  }

  function radios(id, key, changed) {
    var group = $(id);
    function set(value) {
      state[key] = value;
      check(group, value);
      changed();
      writeUrl();
    }
    group.addEventListener("click", function (e) {
      var b = e.target.closest("button");
      if (b) set(b.dataset.v);
    });
    group.addEventListener("keydown", function (e) {
      var step = { ArrowRight: 1, ArrowDown: 1, ArrowLeft: -1, ArrowUp: -1 }[e.key];
      if (!step) return;
      e.preventDefault();
      var all = Array.from(group.querySelectorAll("button:not(:disabled)"));
      var next = all[(all.indexOf(e.target) + step + all.length) % all.length];
      set(next.dataset.v);
      next.focus();
    });
    check(group, state[key]);
  }

  // Draws the replay at `at` milliseconds of measured time.
  function lanes(pair, at) {
    var top = Math.max(pair[0], pair[1]);
    ["m", "q"].forEach(function (who, i) {
      var t = Math.min(at, pair[i]);
      $("f" + who).style.transform = "scaleX(" + t / top + ")";
      $("o" + who).textContent = fmt(t) + " ms";
    });
  }

  function run() {
    cancelAnimationFrame(frame);
    var data = TIMES[state.case], pair = data.ops[state.op];
    var top = Math.max(pair[0], pair[1]), x = pair[0] / pair[1];
    $("racenote").textContent = data.note;
    $("ratio").textContent = x >= 1 ? x.toFixed(1) + "× faster" : (1 / x).toFixed(1) + "× slower";
    $("ratiotxt").textContent = "Quire takes " + Math.round(pair[1] / pair[0] * 100) + "% of MuPDF’s time (" + fmt(pair[1]) + " ms against " + fmt(pair[0]) + " ms).";
    var mem = data.mem && data.mem[state.op];
    $("mem").hidden = !mem;
    if (mem) $("mem").textContent = "Peak memory: " + fmt(mem[1]) + " MB for Quire against " + fmt(mem[0]) + " MB for MuPDF, " + (mem[0] / mem[1]).toFixed(1) + "× less.";
    if (reduce) return lanes(pair, top);
    var start = null;
    frame = requestAnimationFrame(function step(ts) {
      if (start === null) start = ts;
      var at = (ts - start) * top / 2400; // the slower engine takes 2.4 s on screen
      lanes(pair, at);
      if (at < top) frame = requestAnimationFrame(step);
    });
  }

  function refreshOps() {
    var ops = TIMES[state.case].ops;
    $("ops").querySelectorAll("button").forEach(function (b) { b.disabled = !ops[b.dataset.v]; });
    if (!ops[state.op]) state.op = "extract";
    check($("ops"), state.op);
  }

  function filter() {
    document.querySelectorAll("#rows tr").forEach(function (r) {
      r.hidden = state.view !== "all" && r.dataset.r !== state.view;
    });
  }

  radios("dataset", "case", function () { refreshOps(); run(); });
  radios("ops", "op", run);
  radios("filter", "view", filter);
  $("replay").addEventListener("click", run);
  refreshOps();
  filter();
  writeUrl();

  if (!reduce && "IntersectionObserver" in window) {
    new IntersectionObserver(function (entries, observer) {
      if (!entries[0].isIntersecting) return;
      observer.disconnect();
      run();
    }, { threshold: .6 }).observe($("race"));
  } else run();
})();
