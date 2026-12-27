/* Hero mark toggles (overview) and Copy buttons on code blocks. */
(function () {
  var sheet = document.getElementById("sheet");
  document.querySelectorAll(".tools button").forEach(function (b) {
    b.addEventListener("click", function () {
      var on = b.getAttribute("aria-pressed") !== "true";
      b.setAttribute("aria-pressed", String(on));
      sheet.classList.toggle("no-" + b.dataset.mark, !on);
    });
  });

  if (!navigator.clipboard) return;
  document.querySelectorAll("pre").forEach(function (pre) {
    var box = document.createElement("div");
    var button = document.createElement("button");
    box.className = "code";
    button.type = "button";
    button.textContent = "Copy";
    button.setAttribute("aria-live", "polite");
    button.addEventListener("click", function () {
      navigator.clipboard.writeText(pre.textContent).then(done("Copied"), done("Not copied"));
    });
    function done(text) {
      return function () {
        button.textContent = text;
        setTimeout(function () { button.textContent = "Copy"; }, 1600);
      };
    }
    pre.replaceWith(box);
    box.append(button, pre);
  });
})();
