// Freezes the rendered DOM from the static fixture body. No network access.
(function () {
  const article = document.getElementById("article");
  const nodes = article.querySelectorAll("[data-unit]");
  const out = document.createElement("main");
  nodes.forEach((node) => {
    const clone = node.cloneNode(true);
    clone.setAttribute("data-rendered", "true");
    out.appendChild(clone);
  });
  document.body.replaceChildren(out);
})();

