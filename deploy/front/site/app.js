"use strict";

(() => {
  const MAX_SAFE = 9007199254740991n;
  const HISTORY_SHOWN = 1000;
  const REJECTS = {
    no_reference: "no reference price is available, so orders are paused",
    collar: "the price is too far from the reference",
    too_large: "the order is too large",
    zero_size: "the size is zero",
    funds: "not enough balance",
    self_trade: "it would trade with your own order",
    too_many_open: "you have too many open orders",
    unknown_account: "the account is not open",
    account_exists: "the account is already open",
    unknown_order: "no such order",
    already_filled: "the order has already filled",
    already_cancelled: "the order is already cancelled",
    already_expired: "the order has already expired",
    changed_by_fill: "a fill changed the order first",
    faucet_used: "the faucet was already claimed today",
    outcome_pending: "a batch outcome is pending; try again in a moment",
  };
  const UNAVAILABLE = {
    records_unavailable: "trading paused: records unavailable",
    clock: "orders paused: the clock is not trusted; cancels still work",
    resuming: "the exchange is catching up; try again in a moment",
    opening: "your account is being opened",
    stopped: "the exchange is not answering; try again shortly",
    unavailable: "the exchange is not answering; try again shortly",
  };

  const app = document.getElementById("app");
  app.setAttribute("aria-busy", "false");
  const showBusy = () => app.setAttribute("aria-busy", String(Boolean(s.writing || s.leaving)));
  const statusLine = document.getElementById("status");
  const actions = document.getElementById("actions");
  const connection = document.getElementById("connection");

  let s = fresh();

  function fresh() {
    return {
      email: "",
      verification: null,
      csrf: null,
      account: null,
      opened: null,
      market: null,
      cursor: null,
      entries: new Map(),
      known: new Set(),
      byClient: new Map(),
      pending: new Map(),
      timer: null,
      interval: 1000,
      polling: false,
      writing: false,
      leaving: false,
    };
  }

  function el(tag, attrs, ...children) {
    const node = document.createElement(tag);
    for (const [k, v] of Object.entries(attrs || {})) {
      if (k === "on") {
        for (const [event, fn] of Object.entries(v)) node.addEventListener(event, fn);
      } else if (k === "text") {
        node.textContent = v;
      } else {
        node.setAttribute(k, v);
      }
    }
    for (const c of children) node.append(c);
    return node;
  }

  function say(text) {
    statusLine.textContent = text;
    actions.replaceChildren();
  }

  function sayWith(text, label, fn) {
    statusLine.textContent = text;
    actions.replaceChildren(el("button", { type: "button", text: label, on: { click: fn } }));
  }

  function amount(text, places) {
    if (typeof text !== "string" || !/^\d+(\.\d+)?$/.test(text)) return null;
    const [whole, frac = ""] = text.split(".");
    if (frac.length > places) return null;
    const n = BigInt(whole) * 10n ** BigInt(places) + BigInt((frac + "0".repeat(places)).slice(0, places) || "0");
    if (n <= 0n || n > MAX_SAFE) return null;
    return n;
  }

  function point(text, places) {
    if (typeof text !== "string" || !/^\d+$/.test(text)) return "?";
    const n = BigInt(text);
    const unit = 10n ** BigInt(places);
    return `${n / unit}.${(n % unit).toString().padStart(places, "0")}`;
  }

  const amounts = {
    ticks(text) {
      const n = amount(text, 2);
      return n === null ? null : n.toString();
    },
    lots(text) {
      const n = amount(text, 4);
      const max = BigInt(s.market ? s.market.max_lots : 10000000);
      return n === null || n > max ? null : n.toString();
    },
    usdt(micros) {
      return point(String(micros), 6);
    },
    btc(sats) {
      return point(String(sats), 8);
    },
  };
  window.fbxAmounts = amounts;

  const price = (ticks) => point(String(ticks), 2);
  const size = (lots) => point((BigInt(lots) * 10000n).toString(), 8);

  const dropped = () => new Promise(() => {});

  async function request(method, path, body, headers, leave) {
    const mine = s;
    const live = () => s === mine && s.leaving === (leave || false);
    if (!live()) return dropped();
    const init = { method, credentials: "same-origin", cache: "no-store", redirect: "error", signal: AbortSignal.timeout(15000), headers: { Accept: "application/json", ...(headers || {}) } };
    if (body !== undefined) {
      init.headers["Content-Type"] = "application/json";
      init.body = JSON.stringify(body);
    }
    let r;
    let text;
    try {
      r = await fetch(path, init);
      text = await r.text();
    } catch (e) {
      if (!live()) return dropped();
      throw e;
    }
    if (!live()) return dropped();
    let data = null;
    try {
      data = text ? JSON.parse(text) : null;
    } catch (e) {
      data = null;
    }
    return { status: r.status, data };
  }

  const kratos = (method, path, body, leave) => request(method, `/auth${path}`, body, undefined, leave);

  function write(method, path, body) {
    return request(method, path, body, { "X-CSRF-Token": s.csrf || "" });
  }

  function messages(flow) {
    const out = [];
    const ui = (flow && flow.ui) || {};
    for (const m of ui.messages || []) out.push(m.text);
    for (const n of ui.nodes || []) for (const m of n.messages || []) out.push(m.text);
    return out.filter((t) => typeof t === "string");
  }

  function csrfOf(flow) {
    for (const n of (flow && flow.ui && flow.ui.nodes) || []) {
      if (n.attributes && n.attributes.name === "csrf_token") return n.attributes.value;
    }
    return "";
  }

  function uuid(id) {
    return typeof id === "string" && /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/.test(id);
  }

  function screen(title, ...children) {
    app.replaceChildren(el("section", {}, el("h2", { text: title }), ...children));
  }

  function alertBox() {
    return el("div", { role: "alert", id: "alert" });
  }

  function showAlert(lines) {
    const box = document.getElementById("alert");
    if (!box) return;
    box.replaceChildren(...lines.map((t) => el("p", { text: t })));
  }

  function field(label, id, type, extra) {
    return el("p", {}, el("label", { for: id, text: label }), el("input", { id, name: id, type, ...(extra || {}) }));
  }

  function form(onSubmit, ...children) {
    return el("form", { on: { submit: (e) => { e.preventDefault(); if (!s.leaving) onSubmit(); } } }, ...children);
  }

  const value = (id) => document.getElementById(id).value;

  async function once(fn) {
    if (s.leaving) return;
    if (s.writing) {
      say("wait for your last request's answer");
      return;
    }
    const mine = s;
    mine.writing = true;
    showBusy();
    try {
      await fn();
    } finally {
      mine.writing = false;
      showBusy();
    }
  }

  function unreachable() {
    say("the exchange is not answering; try again shortly");
  }

  async function boot() {
    stop();
    s = fresh();
    showBusy();
    let w;
    try {
      w = await kratos("GET", "/sessions/whoami");
    } catch (e) {
      showSignIn();
      unreachable();
      return;
    }
    if (w.status === 200 && w.data && w.data.authenticator_assurance_level === "aal2") {
      await enterTrading();
    } else if (w.status === 200) {
      await showSecondFactor();
    } else if (w.status === 403 && w.data && w.data.code === "aal" && uuid(w.data.flow)) {
      await showTotpLogin(w.data.flow);
    } else {
      showSignIn();
    }
  }

  function showSignUp() {
    screen("Sign up",
      el("aside", { role: "note", "aria-label": "Before you sign up" },
        el("p", { text: "Your sign-in details are kept apart from the trading records and cannot be rebuilt from them." }),
        el("p", { text: "If you lose your password, the operator resets it and you keep your account." }),
        el("p", { text: "If you lose your authenticator after your account opens, you can only get a new account." }),
        el("p", { text: "If you ask for a fresh account instead, the old account and its faucet balance are lost." }),
        el("p", { text: "A session lasts 24 hours; then you sign in again." })),
      form(signUp, field("Email", "email", "email", { autocomplete: "username", required: "" }),
        field("Password", "password", "password", { autocomplete: "new-password", required: "" }),
        alertBox(), el("button", { type: "submit", text: "Sign up" })),
      el("button", { type: "button", text: "I already have an account", on: { click: () => { say(""); showSignIn(); } } }));
  }

  async function signUp() {
    const email = value("email");
    const password = value("password");
    try {
      const flow = await kratos("GET", "/self-service/registration/browser");
      if (flow.status !== 200 || !uuid(flow.data && flow.data.id)) return unreachable();
      const r = await kratos("POST", `/self-service/registration?flow=${flow.data.id}`,
        { method: "password", traits: { email }, password, csrf_token: csrfOf(flow.data) });
      if (r.status === 400) return showAlert(messages(r.data));
      if (r.status !== 200) return unreachable();
      s.email = email;
      const next = ((r.data && r.data.continue_with) || []).find((c) => c.action === "show_verification_ui");
      if (next && next.flow && uuid(next.flow.id)) {
        s.verification = next.flow.id;
        showVerify();
        say("we sent a code to your email");
      } else {
        await sendCode();
      }
    } catch (e) {
      unreachable();
    }
  }

  async function sendCode() {
    const flow = await kratos("GET", "/self-service/verification/browser");
    if (flow.status !== 200 || !uuid(flow.data && flow.data.id)) return unreachable();
    const r = await kratos("POST", `/self-service/verification?flow=${flow.data.id}`,
      { method: "code", email: s.email, csrf_token: csrfOf(flow.data) });
    if (r.status !== 200) return showAlert(messages(r.data));
    s.verification = flow.data.id;
    showVerify();
    say("we sent a code to your email");
  }

  function showVerify() {
    screen("Verify your email",
      form(verify, field("Code", "code", "text", { inputmode: "numeric", autocomplete: "one-time-code", required: "" }),
        alertBox(), el("button", { type: "submit", text: "Verify" })),
      el("button", { type: "button", text: "Send a new code", on: { click: () => sendCode().catch(unreachable) } }));
  }

  async function verify() {
    const code = value("code");
    try {
      const flow = await kratos("GET", `/self-service/verification/flows?id=${s.verification}`);
      if (flow.status !== 200) {
        say("the code expired; we are sending a new one");
        return sendCode();
      }
      const r = await kratos("POST", `/self-service/verification?flow=${s.verification}`,
        { method: "code", code, csrf_token: csrfOf(flow.data) });
      if (r.status === 200 && r.data && r.data.state === "passed_challenge") {
        showSignIn();
        say("your email is verified; sign in");
        return;
      }
      if (r.status === 410 || r.status === 403) {
        say("the code expired; we are sending a new one");
        return sendCode();
      }
      showAlert(messages(r.data));
    } catch (e) {
      unreachable();
    }
  }

  function showSignIn() {
    stop();
    screen("Sign in",
      form(signIn, field("Email", "email", "email", { autocomplete: "username", required: "" }),
        field("Password", "password", "password", { autocomplete: "current-password", required: "" }),
        alertBox(), el("button", { type: "submit", text: "Sign in" })),
      el("button", { type: "button", text: "Create an account", on: { click: () => { say(""); showSignUp(); } } }));
  }

  async function signIn() {
    const email = value("email");
    const password = value("password");
    try {
      const flow = await kratos("GET", "/self-service/login/browser");
      if (flow.status !== 200 || !uuid(flow.data && flow.data.id)) return unreachable();
      const r = await kratos("POST", `/self-service/login?flow=${flow.data.id}`,
        { method: "password", identifier: email, password, csrf_token: csrfOf(flow.data) });
      const error = r.data && r.data.error && r.data.error.id;
      if (r.status === 200) {
        say("");
        return r.data.session && r.data.session.authenticator_assurance_level === "aal2" ? enterTrading() : showSecondFactor();
      }
      if (r.status === 422 && error === "browser_location_change_required") return stepUp();
      if (r.status === 403 && error === "session_verified_address_required") {
        const details = (r.data.error && r.data.error.details) || {};
        const next = (details.continue_with || []).find((c) => c.action === "show_verification_ui");
        s.email = email;
        if (next && next.flow && uuid(next.flow.id)) {
          s.verification = next.flow.id;
          showVerify();
          say("verify your email first: we sent a code");
          return;
        }
        return sendCode();
      }
      if (r.status === 400) return showAlert(messages(r.data));
      unreachable();
    } catch (e) {
      unreachable();
    }
  }

  async function stepUp() {
    const w = await kratos("GET", "/sessions/whoami");
    if (w.status === 403 && w.data && w.data.code === "aal" && uuid(w.data.flow)) return showTotpLogin(w.data.flow);
    if (w.status === 200 && w.data.authenticator_assurance_level === "aal2") return enterTrading();
    sessionEnded();
  }

  function sessionEnded() {
    stop();
    s = fresh();
    showBusy();
    showSignIn();
    say("your session ended; sign in again");
  }

  async function showTotpLogin(id) {
    stop();
    screen("Authenticator code",
      form(() => totpLogin(id), field("Code", "code", "text", { inputmode: "numeric", autocomplete: "one-time-code", required: "" }),
        alertBox(), el("button", { type: "submit", text: "Continue" })));
  }

  async function totpLogin(id) {
    const code = value("code");
    try {
      const flow = await kratos("GET", `/self-service/login/flows?id=${id}`);
      if (flow.status !== 200) return stepUp();
      const r = await kratos("POST", `/self-service/login?flow=${id}`,
        { method: "totp", totp_code: code, csrf_token: csrfOf(flow.data) });
      if (r.status === 200) {
        say("");
        return enterTrading();
      }
      if (r.status === 400) return showAlert(messages(r.data));
      unreachable();
    } catch (e) {
      unreachable();
    }
  }

  async function showSecondFactor() {
    stop();
    let flow;
    try {
      flow = await kratos("GET", "/self-service/settings/browser");
    } catch (e) {
      return unreachable();
    }
    if (flow.status === 403 && flow.data && flow.data.code === "aal" && uuid(flow.data.flow)) return showTotpLogin(flow.data.flow);
    if (flow.status !== 200 || !uuid(flow.data && flow.data.id)) {
      showSignIn();
      return unreachable();
    }
    const node = flow.data.ui.nodes.find((n) => n.attributes && n.attributes.id === "totp_secret_key");
    const secret = node && node.attributes.text && node.attributes.text.text;
    if (typeof secret !== "string") return enterTrading();
    const id = flow.data.id;
    screen("Second factor",
      el("p", { text: "Add this key to your authenticator app, then enter the code it shows." }),
      el("p", {}, el("code", { "aria-label": "Authenticator secret", text: secret })),
      form(() => enrol(id), field("Code", "code", "text", { inputmode: "numeric", autocomplete: "one-time-code", required: "" }),
        alertBox(), el("button", { type: "submit", text: "Enrol" })));
  }

  async function enrol(id) {
    const code = value("code");
    try {
      const flow = await kratos("GET", `/self-service/settings/flows?id=${id}`);
      if (flow.status !== 200) return showSecondFactor();
      const r = await kratos("POST", `/self-service/settings?flow=${id}`,
        { method: "totp", totp_code: code, csrf_token: csrfOf(flow.data) });
      if (r.status === 200) {
        say("");
        return enterTrading();
      }
      if (r.status === 403 && r.data && r.data.code === "aal" && uuid(r.data.flow)) return showTotpLogin(r.data.flow);
      showAlert(messages(r.data));
    } catch (e) {
      unreachable();
    }
  }

  async function readSession() {
    const mine = s;
    for (let i = 0; i < 60; i += 1) {
      const r = await request("GET", "/v1/session");
      if (s !== mine) return false;
      if (r.status === 200) {
        s.csrf = r.data.csrf;
        s.account = r.data.account;
        s.opened = r.data.opened;
        return true;
      }
      if (r.status === 503 && r.data && r.data.code === "opening") {
        say(UNAVAILABLE.opening);
        await new Promise((done) => setTimeout(done, 1000));
        continue;
      }
      if (r.status === 403 && r.data && r.data.code === "aal") {
        await stepUp();
        return false;
      }
      if (r.status === 401) {
        sessionEnded();
        return false;
      }
      say(errorText(r));
      return false;
    }
    return false;
  }

  async function enterTrading() {
    stop();
    try {
      if (!(await readSession())) return;
      const m = await request("GET", "/v1/markets");
      if (m.status !== 200) return say(errorText(m));
      s.market = m.data;
      s.interval = Math.max(1000, Number(m.data.seal_interval_ms) || 1000);
    } catch (e) {
      return unreachable();
    }
    s.cursor = s.opened;
    renderTrading();
    say("");
    await refresh();
    await readKeys(true);
    schedule();
  }

  function stop() {
    if (s.timer) clearTimeout(s.timer);
    s.timer = null;
  }

  function schedule() {
    stop();
    if (s.leaving) return;
    s.timer = setTimeout(async () => {
      await refresh();
      if (s.timer !== null) schedule();
    }, s.interval);
  }

  function seconds(ms) {
    const n = Math.round(ms / 1000);
    return n === 1 ? "1 second" : `${n} seconds`;
  }

  function renderTrading() {
    const m = s.market;
    const balances = el("dl", { "aria-label": "Balances" });
    for (const [name, id] of [["USDT available", "usdt_available"], ["USDT reserved", "usdt_reserved"],
      ["BTC available", "btc_available"], ["BTC reserved", "btc_reserved"], ["Fee reserved", "fee_reserved"]]) {
      balances.append(el("dt", { text: name }), el("dd", { "aria-label": name, id: `b-${id}`, text: "…" }));
    }
    const sideSelect = el("select", { id: "side", name: "side" }, el("option", { value: "buy", text: "buy" }), el("option", { value: "sell", text: "sell" }));
    const tifSelect = el("select", { id: "tif", name: "tif" }, el("option", { value: "GTC", text: "GTC" }), el("option", { value: "IOC", text: "IOC" }));
    screen("Trading",
      el("p", { text: `${m.market}: tick ${m.tick} USDT, lot ${m.lot} BTC, fee ${point(String(m.taker_fee_micros), 6)} USDT per fill, a seal every ${seconds(s.interval)}.` }),
      el("h3", { text: "Balances" }), balances,
      el("button", { type: "button", text: "Claim faucet", on: { click: () => once(faucet) } }),
      el("h3", { text: "Order" }),
      form(() => once(placeFromForm),
        el("p", {}, el("label", { for: "side", text: "Side" }), sideSelect),
        field("Price", "price", "text", { inputmode: "decimal", autocomplete: "off" }),
        field("Size", "size", "text", { inputmode: "decimal", autocomplete: "off" }),
        el("p", {}, el("label", { for: "tif", text: "Time in force" }), tifSelect),
        el("button", { type: "submit", text: "Place order" })),
      el("p", { text: "Everyone in a batch gets one price; when resting orders fill, a buyer pays up to their limit, so treat your limit as the price you will pay." }),
      el("p", { text: "Arriving first in a batch earns no better price; speed still matters for getting in before the seal and for reacting to outside prices." }),
      el("h3", { text: "Open orders" }),
      el("table", { "aria-label": "Open orders" }, el("thead", {}, el("tr", {}, ...["Order", "Seq", "Side", "Price", "Size", "Time in force", "Batch", "Queued", "Fee reserve", ""].map((h) => el("th", { text: h })))), el("tbody", { id: "orders" })),
      el("button", { type: "button", text: "Cancel all", on: { click: () => once(cancelAll) } }),
      el("h3", { text: "API keys" }),
      form(() => once(createKey),
        el("p", {}, el("label", { for: "scope", text: "Scope" }), el("select", { id: "scope", name: "scope" }, el("option", { value: "read", text: "read" }), el("option", { value: "trade", text: "trade" }))),
        field("Address ranges (optional, comma-separated)", "ranges", "text", { autocomplete: "off" }),
        el("button", { type: "submit", text: "Create key" })),
      el("div", { id: "new-key" }),
      el("button", { type: "button", text: "Refresh keys", on: { click: () => once(() => readKeys(false)) } }),
      el("table", { "aria-label": "API keys" }, el("thead", {}, el("tr", {}, ...["Key", "Scope", "State", "Ranges", "Addresses", ""].map((h) => el("th", { text: h })))), el("tbody", { id: "keys" })),
      el("h3", { text: "History" }),
      el("ul", { "aria-label": "History", id: "history" }),
      el("button", { type: "button", text: "Sign out", on: { click: signOut } }));
  }

  async function refresh() {
    if (s.polling || !s.cursor) return;
    const mine = s;
    mine.polling = true;
    try {
      for (let round = 0; round < 2; round += 1) {
        const b = await request("GET", "/v1/balance");
        if (s !== mine || !handleRead(b)) return;
        for (const id of ["usdt_available", "usdt_reserved", "fee_reserved"]) setText(`b-${id}`, amounts.usdt(b.data[id]));
        for (const id of ["btc_available", "btc_reserved"]) setText(`b-${id}`, amounts.btc(b.data[id]));
        const o = await request("GET", "/v1/orders/open");
        if (s !== mine || !handleRead(o)) return;
        renderOrders(o.data.orders || []);
        const h = await readHistory(mine);
        if (s !== mine) return;
        if (h === "again") continue;
        if (h !== "done") return;
        resolvePending();
        connection.textContent = "";
        s.interval = Math.max(1000, Number(s.market.seal_interval_ms) || 1000);
        return;
      }
    } catch (e) {
      if (s === mine) connection.textContent = "the exchange is not answering; retrying";
    } finally {
      mine.polling = false;
    }
  }

  function setText(id, text) {
    const node = document.getElementById(id);
    if (node) node.textContent = text;
  }

  function handleRead(r) {
    if (r.status === 200) return true;
    if (r.status === 401) {
      sessionEnded();
    } else if (r.status === 403 && r.data && r.data.code === "aal") {
      stepUp();
    } else if (r.status === 429) {
      s.interval = Math.min(60000, s.interval * 2);
      connection.textContent = "too many requests; reading less often";
    } else {
      connection.textContent = errorText(r);
    }
    return false;
  }

  function renderOrders(orders) {
    const body = document.getElementById("orders");
    if (!body) return;
    body.replaceChildren(...orders.map((o) => el("tr", {},
      el("td", { text: `order ${o.id}` }), el("td", { text: `seq ${o.seq}` }), el("td", { text: String(o.side) }), el("td", { text: price(o.price) }),
      el("td", { text: size(o.lots) }), el("td", { text: String(o.tif) }),
      el("td", { text: o.batch === null || o.batch === undefined ? "in the open batch" : `batch ${o.batch}` }),
      el("td", { text: (o.queued || []).map((q) => (q && q.request) || "request").join(", ") }),
      el("td", { text: amounts.usdt(o.fee_reserved) }),
      el("td", {}, el("button", { type: "button", text: "Cancel", on: { click: () => once(() => cancel(o.id)) } })))));
  }

  async function readHistory(mine) {
    for (let page = 0; page < 1000; page += 1) {
      const c = s.cursor;
      const r = await request("GET", `/v1/history?from_gen=${encodeURIComponent(c.gen)}&from_seq=${encodeURIComponent(c.seq)}`);
      if (s !== mine) return "failed";
      if (r.status === 409 && r.data && r.data.code === "off_chain") {
        s.entries.clear();
        s.known.clear();
        s.byClient.clear();
        s.pending.clear();
        renderHistory();
        if (!(await readSession())) return "failed";
        s.cursor = s.opened;
        say("records were recovered after an outage; your history continues from the recovery point");
        return "again";
      }
      if (!handleRead(r)) return "failed";
      for (const e of r.data.entries || []) {
        const key = `${e.position.gen}:${e.position.seq}`;
        if (s.entries.has(key)) continue;
        s.entries.set(key, e);
        const id = e.body && e.body.client_id;
        if ((e.kind === "order_accepted" || e.kind === "order_rejected") && Number.isSafeInteger(id)) {
          s.known.add(id);
          s.byClient.set(id, e);
        }
      }
      if (r.data.next === null) break;
      s.cursor = r.data.next;
    }
    renderHistory();
    return "done";
  }

  function describe(e) {
    const b = e.body || {};
    switch (e.kind) {
      case "account_opened":
        return "Account opened";
      case "faucet_credit":
        return `Faucet credit: ${(b.credits || []).map((c) => `${c.asset === "BTC" ? amounts.btc(c.amount) : amounts.usdt(c.amount)} ${c.asset}`).join(" and ")}`;
      case "order_accepted":
        return `Order accepted: order ${e.position.seq}, ${b.side} ${size(b.lots)} BTC at ${price(b.price)} USDT, ${b.tif}`;
      case "order_rejected":
        return `Order rejected: ${b.side} ${size(b.lots)} BTC at ${price(b.price)} USDT: ${REJECTS[b.reason] || b.reason}`;
      case "order_cancelled":
        return `Order ${b.order} cancelled`;
      case "order_modified":
        return `Order ${b.order} lowered to ${size(b.lots)} BTC`;
      case "order_replaced":
        return `Order ${b.order} replaced at ${price(b.price)} USDT, ${size(b.lots)} BTC`;
      case "order_expired":
        return `Order ${b.order} expired`;
      case "fee_released":
        return `Fee reserve of order ${b.order} released: ${amounts.usdt(b.released)} USDT`;
      case "request_queued":
        return `A ${b.request} of order ${b.order} queued until the batch outcome`;
      case "request_refused":
        return `A queued ${b.request} of order ${b.order} was refused: ${REJECTS[b.reason] || b.reason}`;
      case "cancel_all":
        return `Cancel all: ${(b.cancelled || []).length} cancelled, ${(b.queued || []).length} queued`;
      case "balance":
        return `Balance ${b.asset}: ${b.asset === "BTC" ? amounts.btc(b.available) : amounts.usdt(b.available)} available, ${b.asset === "BTC" ? amounts.btc(b.reserved) : amounts.usdt(b.reserved)} reserved`;
      case "fill":
        return `Fill of order ${b.order}: ${size(b.lots)} BTC at ${price(b.price)} USDT, fee ${amounts.usdt(b.fee)} USDT`;
      case "rotation":
        return `Tie rotation number ${b.number}`;
      default:
        return String(e.kind);
    }
  }

  function renderHistory() {
    const list = document.getElementById("history");
    if (!list) return;
    const shown = [...s.entries.values()].sort((a, b) => b.position.seq - a.position.seq).slice(0, HISTORY_SHOWN);
    list.replaceChildren(...shown.map((e) => el("li", { text: describe(e) })));
  }

  function outcomeOf(e) {
    if (e.kind === "order_accepted") return `accepted as order ${e.position.seq}`;
    return `rejected: ${REJECTS[e.body.reason] || e.body.reason}`;
  }

  function resolvePending() {
    for (const [id, p] of s.pending) {
      const e = s.byClient.get(id);
      if (!e) continue;
      s.pending.delete(id);
      if (p.unknown) say(`order found: ${outcomeOf(e)}`);
    }
  }

  function errorText(r) {
    const code = r.data && r.data.code;
    if (r.status === 503) return UNAVAILABLE[code] || UNAVAILABLE.unavailable;
    if (r.status === 409) return REJECTS[code] || "the exchange refused the request";
    if (r.status === 429) return "too many requests; wait a moment";
    if (r.status === 401) return "your session ended; sign in again";
    return "the request was refused";
  }

  function drawId() {
    for (let i = 0; i < 100; i += 1) {
      const a = new Uint32Array(2);
      crypto.getRandomValues(a);
      const id = (a[0] & 0x1fffff) * 4294967296 + a[1];
      if (id !== 0 && !s.known.has(id) && !s.pending.has(id)) return id;
    }
    return null;
  }

  async function placeFromForm() {
    const unknown = [...s.pending].find(([, p]) => p.unknown);
    if (unknown) return sayWith("an earlier order's outcome is still unknown: retry it, or wait until it is found", "Retry", () => once(() => sendPlace(unknown[0])));
    if (s.pending.size) return say("wait for your last order's answer");
    const ticks = amounts.ticks(value("price"));
    if (ticks === null) return say("the price must be a whole number of 0.01 USDT, above zero");
    const lots = amounts.lots(value("size"));
    if (lots === null) return say(`the size must be a whole number of 0.0001 BTC, above zero and at most ${size(s.market.max_lots)} BTC`);
    const id = drawId();
    if (id === null) return say("no free order id could be drawn; try again");
    const order = { client_id: id, side: value("side"), price: Number(ticks), lots: Number(lots), tif: value("tif").toLowerCase() };
    s.pending.set(id, { order, unknown: false });
    await sendPlace(id);
  }

  async function sendPlace(id) {
    const p = s.pending.get(id);
    if (!p) return;
    const r = await guarded("POST", "/v1/orders", p.order);
    if (r === null) {
      p.unknown = true;
      say("outcome unknown: reading your orders and history");
      await refresh();
      if (s.pending.has(id)) sayWith("outcome unknown: your order may or may not be placed", "Retry", () => once(() => sendPlace(id)));
      return;
    }
    s.pending.delete(id);
    if (r.status === 200 && r.data.reply === "accepted") say(`accepted as order ${r.data.order}`);
    else if (r.status === 409) say(`rejected: ${REJECTS[r.data.code] || r.data.code}`);
    else return afterWriteError(r);
    await refresh();
  }

  async function guarded(method, path, body) {
    let r;
    try {
      r = await write(method, path, body);
    } catch (e) {
      return null;
    }
    if (r.status === 503 && r.data && r.data.code === "records_unavailable_pending") return null;
    if (r.status !== 403 || !r.data || r.data.code !== "csrf") return r;
    try {
      const fresh = await request("GET", "/v1/session");
      if (fresh.status !== 200) return null;
      s.csrf = fresh.data.csrf;
      r = await write(method, path, body);
    } catch (e) {
      return null;
    }
    if (r.status === 503 && r.data && r.data.code === "records_unavailable_pending") return null;
    return r;
  }

  const KEY_ID = /^[0-9a-f]{32}$/;

  async function readKeys(keepNew) {
    const mine = s;
    if (!keepNew) document.getElementById("new-key")?.replaceChildren();
    let r;
    try {
      r = await request("GET", "/v1/keys");
    } catch (e) {
      if (s === mine) say("the keys could not be read; refresh to try again");
      return;
    }
    if (s !== mine || !handleRead(r)) return;
    renderKeys(Array.isArray(r.data && r.data.keys) ? r.data.keys : []);
  }

  function renderKeys(keys) {
    const body = document.getElementById("keys");
    if (!body) return;
    body.replaceChildren(...keys.filter((k) => KEY_ID.test(k.id)).map((k) => {
      const addresses = Array.isArray(k.addresses) ? k.addresses.map(String) : [];
      const ranges = Array.isArray(k.ranges) ? k.ranges.map(String) : [];
      const buttons = [];
      if (k.state === "suspended") buttons.push(el("button", { type: "button", text: "Confirm", on: { click: () => once(() => keyAction("POST", `/v1/keys/${k.id}/confirm`, "key confirmed")) } }));
      if (addresses.length) buttons.push(el("button", { type: "button", text: "Clear addresses", on: { click: () => once(() => keyAction("DELETE", `/v1/keys/${k.id}/addresses`, "addresses cleared")) } }));
      if (k.state !== "revoked") buttons.push(el("button", { type: "button", text: "Revoke", on: { click: () => once(() => keyAction("DELETE", `/v1/keys/${k.id}`, "key revoked")) } }));
      return el("tr", {},
        el("td", { text: k.id }),
        el("td", { text: String(k.scope) }),
        el("td", { "aria-label": "State", text: String(k.state) }),
        el("td", { text: ranges.length ? ranges.join(", ") : "any" }),
        el("td", { "aria-label": "Addresses", text: addresses.length ? addresses.join(", ") : "none" }),
        el("td", {}, ...buttons));
    }));
  }

  async function createKey() {
    const scope = value("scope");
    const raw = value("ranges").trim();
    const ranges = raw ? raw.split(",").map((r) => r.trim()) : [];
    if (ranges.some((r) => !r)) return say("each address range must be written out, separated by commas");
    const mine = s;
    let r;
    try {
      r = await write("POST", "/v1/keys", { scope, ranges });
    } catch (e) {
      if (s !== mine) return;
      say("outcome unknown: revoke any key you do not recognise and create it again");
      await readKeys(false);
      return;
    }
    if (s !== mine) return;
    if (r.status === 200 && r.data && KEY_ID.test(r.data.id) && /^[0-9a-f]{64}$/.test(r.data.secret)) {
      document.getElementById("new-key")?.replaceChildren(
        el("p", { text: "this is shown once; store it now" }),
        el("dl", {},
          el("dt", { text: "Key id" }), el("dd", { "aria-label": "Key id", text: r.data.id }),
          el("dt", { text: "Key secret" }), el("dd", { "aria-label": "Key secret", text: r.data.secret })));
      say("key created");
      await readKeys(true);
      return;
    }
    if (r.status === 403 && r.data && r.data.code === "environment") return say("keys are not offered here yet");
    return afterWriteError(r);
  }

  async function keyAction(method, path, done) {
    const mine = s;
    let r;
    try {
      r = await write(method, path);
    } catch (e) {
      if (s !== mine) return;
      say("outcome unknown: the list shows what happened");
      await readKeys(false);
      return;
    }
    if (s !== mine) return;
    if (r.status === 200) {
      say(done);
      await readKeys(false);
      return;
    }
    if (r.status === 409 && r.data && r.data.code === "state") {
      say("that key is not suspended");
      await readKeys(false);
      return;
    }
    afterWriteError(r);
  }

  function afterWriteError(r) {
    if (r.status === 401) return sessionEnded();
    if (r.status === 403 && r.data && r.data.code === "aal") return stepUp();
    say(errorText(r));
  }

  async function cancel(order) {
    const r = await guarded("DELETE", `/v1/orders/${order}`);
    if (r === null) {
      say("outcome unknown: reading your orders; the cancel is not sent again");
      return refresh();
    }
    if (r.status === 200 && r.data.reply === "queued") say("cancel queued: it applies after this batch's outcome, unless the outcome fills the order");
    else if (r.status === 200) say(`order ${order} cancelled`);
    else if (r.status === 409) say(`not cancelled: ${REJECTS[r.data.code] || r.data.code}`);
    else return afterWriteError(r);
    await refresh();
  }

  async function cancelAll() {
    const r = await guarded("DELETE", "/v1/orders");
    if (r === null) {
      say("outcome unknown: reading your orders; cancel all is not sent again");
      return refresh();
    }
    if (r.status === 200) say(`${(r.data.cancelled || []).length} cancelled, ${(r.data.queued || []).length} queued until the batch outcome`);
    else return afterWriteError(r);
    await refresh();
  }

  async function faucet() {
    const r = await guarded("POST", "/v1/faucet");
    if (r === null) {
      say("outcome unknown: reading your balance");
      return refresh();
    }
    if (r.status === 200) say("faucet claimed");
    else if (r.status === 409) say(REJECTS[r.data.code] || "the faucet refused");
    else return afterWriteError(r);
    await refresh();
  }

  async function signOut() {
    stop();
    const attempt = {};
    s.leaving = attempt;
    showBusy();
    try {
      const start = await kratos("GET", "/self-service/logout/browser", undefined, attempt);
      if (start.status !== 200 || !start.data || typeof start.data.logout_token !== "string") throw new Error("logout");
      const end = await kratos("GET", `/self-service/logout?token=${encodeURIComponent(start.data.logout_token)}`, undefined, attempt);
      if (end.status !== 204 && end.status !== 200) throw new Error("logout");
    } catch (e) {
      sayWith("sign-out failed: your session may still be active", "Try again", signOut);
      return;
    }
    stop();
    s = fresh();
    showBusy();
    connection.textContent = "";
    showSignIn();
    say("signed out");
  }

  window.addEventListener("pageshow", (e) => {
    if (!e.persisted) return;
    stop();
    s = fresh();
    showBusy();
    app.replaceChildren();
    say("");
    connection.textContent = "";
    boot();
  });

  boot();
})();
