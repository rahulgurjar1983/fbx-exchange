"use strict";

(() => {
  const pill = document.getElementById("money");
  const menu = document.getElementById("sitemenu");
  const path = location.pathname.replace(/index\.html$/, "");
  const current = path === "/docs/quickstart/" ? "/docs/" : path;

  window.fbxSetMoneyMode = (mode) => {
    pill.textContent = mode === "mainnet" ? "REAL MONEY" : mode === "certification" ? "TEST MONEY" : "";
    pill.className = mode === "mainnet" ? "pill-real" : "pill-test";
    pill.hidden = !pill.textContent;
  };

  if (path === "/") {
    const bar = document.querySelector("body > header");
    const late = () => {
      bar.classList.add("header-late");
      document.body.append(bar);
      const pad = () => { document.body.style.paddingTop = bar.offsetHeight + "px"; };
      new ResizeObserver(pad).observe(bar);
      pad();
    };
    if (document.readyState === "loading") document.addEventListener("DOMContentLoaded", late);
    else late();
  }

  for (const link of document.querySelectorAll('.sitebar a')) {
    if (link.getAttribute("href") === current) link.setAttribute("aria-current", "page");
  }

  menu.addEventListener("click", (event) => {
    if (event.target.closest("nav a")) menu.open = false;
  });
  menu.addEventListener("keydown", (event) => {
    if (event.key !== "Escape" || !menu.open) return;
    menu.open = false;
    menu.querySelector("summary").focus();
  });

  if (path !== "/") {
    fetch("/v1/markets", { headers: { Accept: "application/json" } })
      .then((answer) => answer.ok ? answer.json() : null)
      .then((market) => window.fbxSetMoneyMode(market?.mode))
      .catch(() => window.fbxSetMoneyMode(null));
  }
})();
