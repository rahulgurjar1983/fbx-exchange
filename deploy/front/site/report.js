"use strict";

(() => {
  const ENDPOINT = "/v1/page-error";
  const MAX_MESSAGE = 300;
  const DEDUPE_MS = 60000;
  const DEDUPE_MAX = 32;
  const seen = new Map();
  const EVENT_VIEWS = new Set(["page", "sign-in", "sign-up", "verify-your-email", "second-factor",
    "authenticator-code", "trade", "orders", "history", "funds", "account", "send-feedback",
    "change-password", "docs", "quickstart", "leaderboard", "market", "terms"]);
  const SIGN_UP_STEPS = new Set(["signup-email", "signup-code", "signup-authenticator"]);

  function cleanView(raw) {
    const lowered = String(raw == null ? "" : raw).toLowerCase().replace(/[^a-z-]+/g, "-").replace(/^-+|-+$/g, "").slice(0, 20);
    return lowered || "page";
  }

  function currentView() {
    try {
      if (typeof window.fbxCurrentView === "function") {
        const v = cleanView(window.fbxCurrentView());
        if (v) return v;
      }
    } catch (e) {
      return cleanView(location.hash && location.hash.length > 1 ? location.hash.slice(1) : "page");
    }
    if (location.hash && location.hash.length > 1) return cleanView(location.hash.slice(1));
    const h = document.querySelector("h2");
    return cleanView(h && h.textContent ? h.textContent : "page");
  }

  function cleanMessage(raw) {
    let text = String(raw == null ? "" : raw);
    text = text.replace(/[\u0000-\u001f\u007f-\u009f]/g, " ");
    text = text.replace(/[\u200b-\u200f\u202a-\u202e\u2066-\u2069\ufeff]/g, "");
    text = text.replace(/[\w.+-]+@[\w-]+(?:\.[\w-]+)+/g, "(address)");
    text = text.replace(/\b(?:https?|wss?):\/\/\S+/gi, "(url)");
    text = text.replace(/[<>]/g, "");
    text = text.replace(/\s+/g, " ").trim();
    if (!text) text = "error";
    if (text.length > MAX_MESSAGE) text = text.slice(0, MAX_MESSAGE).trim();
    return text || "error";
  }

  function cleanStatus(status) {
    if (typeof status === "number" && Number.isInteger(status) && status >= 100 && status <= 599) return status;
    return null;
  }

  function cleanCode(code) {
    if (typeof code === "string" && /^[a-z0-9_]{1,64}$/.test(code)) return code;
    return null;
  }

  function pathShape(path) {
    let p = String(path == null ? "" : path).split("?")[0].split("#")[0];
    const parts = p.split("/").map((seg) => /^(?:[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}|[0-9a-fA-F]{16,}|\d+)$/.test(seg) ? ":id" : seg);
    p = parts.join("/");
    if (!p) p = "/";
    if (p.length > 120) p = p.slice(0, 120);
    return p;
  }

  function send(payload, event = false) {
    const headers = { "Content-Type": "application/json", Accept: "application/json" };
    if (event) headers["X-Fbx-Page-Event"] = "1";
    try {
      const asked = fetch(ENDPOINT, {
        method: "POST",
        credentials: "omit",
        cache: "no-store",
        headers,
        body: JSON.stringify(payload),
        ...(event ? { keepalive: true, referrerPolicy: "no-referrer" } : {}),
      });
      if (asked && typeof asked.catch === "function") asked.catch(() => {});
    } catch (e) {
      return;
    }
  }

  function reportPageError(message, status, code) {
    const text = cleanMessage(message);
    const key = `${text}\u0000${cleanStatus(status)}\u0000${cleanCode(code)}`;
    const now = Date.now();
    const last = seen.get(key);
    if (last !== undefined && now - last < DEDUPE_MS) return;
    if (seen.size >= DEDUPE_MAX) seen.delete(seen.keys().next().value);
    seen.set(key, now);
    send({ message: text, view: currentView(), status: cleanStatus(status), code: cleanCode(code) });
  }

  function reportEvent(event, view) {
    const allowed = event === "sign_up_opened" ? view === "sign-up"
      : event === "sign_up_left" ? SIGN_UP_STEPS.has(view)
      : (event === "first_order_placed" || event === "navigation_used") && EVENT_VIEWS.has(view);
    if (allowed) send({ message: event, view, status: null, code: "visitor_event" }, true);
  }

  function requestFailed(method, path, status, code, name) {
    const verb = /^[A-Za-z]+$/.test(String(method == null ? "" : method)) ? String(method).toUpperCase() : "?";
    let text = `request failed: ${verb} ${pathShape(path)}`;
    if (name) text += `: ${String(name)}`;
    reportPageError(text, status, code);
  }

  function describe(error, fallback) {
    if (error && typeof error === "object") {
      const name = error.name ? String(error.name) : "";
      const message = error.message ? String(error.message) : "";
      if (name && message) return `${name}: ${message}`;
      if (message) return message;
      if (name) return name;
    }
    if (typeof fallback === "string" && fallback) return fallback;
    return "error";
  }

  window.addEventListener("error", (event) => {
    reportPageError(describe(event && event.error, event && event.message), null, null);
  });

  window.addEventListener("unhandledrejection", (event) => {
    const reason = event && event.reason;
    reportPageError(describe(reason, reason == null ? "unhandled rejection" : String(reason)), null, null);
  });

  const page = document.currentScript && document.currentScript.dataset.view;
  window.addEventListener("click", (event) => {
    const entry = event.target?.closest("nav a, .sitemenu > summary");
    if (entry && !(entry.matches("summary") && entry.parentElement.open)) {
      const view = page || currentView();
      reportEvent("navigation_used", EVENT_VIEWS.has(view) ? view : "page");
    }
  }, true);

  window.fbxPageErrors = { reportPageError, requestFailed, reportEvent };
})();
