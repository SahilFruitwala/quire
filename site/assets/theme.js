/* Theme toggle: auto, light, dark. Shared by both pages. */
(function () {
  var root = document.documentElement;
  var themeBtn = document.getElementById("theme");
  if (!themeBtn) return;
  var modes = ["auto", "light", "dark"];
  var names = { auto: "match system", light: "light", dark: "dark" };
  var mode = "auto";
  try {
    var saved = localStorage.getItem("quire-theme");
    if (saved === "light" || saved === "dark") mode = saved;
  } catch (e) {}
  function applyTheme() {
    if (mode === "auto") root.removeAttribute("data-theme");
    else root.setAttribute("data-theme", mode);
    root.style.colorScheme = mode === "auto" ? "light dark" : mode;
    var next = modes[(modes.indexOf(mode) + 1) % 3];
    themeBtn.setAttribute("data-mode", mode);
    themeBtn.setAttribute("title", "Theme: " + names[mode]);
    themeBtn.setAttribute("aria-label", "Theme: " + names[mode] + ". Switch to " + names[next] + ".");
  }
  themeBtn.addEventListener("click", function () {
    mode = modes[(modes.indexOf(mode) + 1) % 3];
    try {
      if (mode === "auto") localStorage.removeItem("quire-theme");
      else localStorage.setItem("quire-theme", mode);
    } catch (e) {}
    applyTheme();
  });
  applyTheme();
})();
