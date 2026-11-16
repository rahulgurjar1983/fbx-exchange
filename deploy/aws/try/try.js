import { clockOffset, historyTarget, nextNonce, nextSealIn, orderTarget, parseKey, priceTicks, sign, wholeLots } from "./sign.js";

const SEATS = [
  ["retail-a", "Retail A"],
  ["retail-b", "Retail B"],
  ["maker", "Maker"],
  ["auditor", "Auditor"],
];
const LOG_KEPT = 50;
const TICK_MS = 250;
const RETRY_CODES = new Set(["timestamp", "generation"]);
const TRADE_ACTIONS = ["faucet", "place", "cancel", "cancel-all"];
const HINTS = {
  nonce: "the key was used elsewhere with a later nonce, or the key was revoked: wait a moment or use a fresh key",
  timestamp: "the server refused the time: read markets to set the clock offset",
  generation: "the generation changed: read markets again",
};

const s = {
  seats: new Map(SEATS.map(([slot, label]) => [slot, { label, key: null }])),
  active: null,
  market: null,
  offset: null,
  nonces: new Map(),
  lastClient: 0,
  historyNext: null,
  queue: Promise.resolve(),
};

const $ = (id) => document.getElementById(id);

function el(tag, props, ...children) {
  const node = document.createElement(tag);
  for (const [k, v] of Object.entries(props || {})) {
    if (k === "text") node.textContent = v;
    else if (k === "on") for (const [ev, f] of Object.entries(v)) node.addEventListener(ev, f);
    else node.setAttribute(k, v);
  }
  node.append(...children);
  return node;
}

function say(text) {
  $("say").textContent = text;
}

function now() {
  return Date.now() + (s.offset || 0);
}

function short(account) {
  return `${account.slice(0, 8)}…${account.slice(-4)}`;
}

function log(method, target, status, answer) {
  const shown = typeof answer === "string" ? answer : JSON.stringify(answer, null, 2);
  const item = el("li", {}, el("div", { class: "req", text: `${method} ${target} → ${status}` }), el("pre", { text: shown }));
  const list = $("log");
  list.prepend(item);
  while (list.children.length > LOG_KEPT) list.lastElementChild.remove();
}

async function readAnswer(response) {
  const text = await response.text();
  if (text === "") return null;
  try {
    return JSON.parse(text);
  } catch {
    return text;
  }
}

function enqueue(job) {
  const run = s.queue.then(job, job);
  s.queue = run.catch(() => undefined);
  return run;
}

function pasteBox(slot) {
  return el("textarea", { id: `key-${slot}`, autocomplete: "off", autocapitalize: "off", spellcheck: "false" });
}

function buildSeats() {
  $("seats").replaceChildren(...SEATS.map(([slot, label]) => el("fieldset", {},
    el("legend", { text: label }),
    el("label", { for: `key-${slot}`, text: "Paste a key line" }),
    pasteBox(slot),
    el("p", { id: `seat-status-${slot}` }),
    el("div", { class: "row" },
      el("button", { type: "button", id: `take-${slot}`, text: "Take key", on: { click: () => take(slot) } }),
      el("button", { type: "button", id: `use-${slot}`, text: `Sign as ${label}`, on: { click: () => use(slot) } }),
      el("button", { type: "button", id: `forget-${slot}`, text: "Forget", on: { click: () => forget(slot) } })))));
  for (const [slot] of SEATS) renderSeat(slot);
  renderActive();
}

function renderSeat(slot) {
  const seat = s.seats.get(slot);
  $(`seat-status-${slot}`).textContent = seat.key ? `account ${short(seat.key.account)} · ${seat.key.scope}` : "empty";
  $(`use-${slot}`).classList.toggle("on", s.active === slot);
}

function renderActive() {
  const seat = s.active && s.seats.get(s.active);
  $("active").textContent = seat && seat.key ? `Signing as ${seat.label} (account ${short(seat.key.account)}, ${seat.key.scope})` : "No seat chosen";
  const readOnly = Boolean(seat && seat.key && seat.key.scope !== "trade");
  for (const id of TRADE_ACTIONS) $(id).disabled = readOnly;
}

function take(slot) {
  const box = $(`key-${slot}`);
  const text = box.value;
  box.replaceWith(pasteBox(slot));
  let key;
  try {
    key = parseKey(text);
  } catch (e) {
    say(e.message);
    return;
  }
  for (const [other, seat] of s.seats) {
    if (other !== slot && seat.key && seat.key.id === key.id) {
      say(`that key is already in ${seat.label}`);
      return;
    }
  }
  s.seats.get(slot).key = key;
  if (s.active === null) s.active = slot;
  say(`${s.seats.get(slot).label} holds account ${short(key.account)}`);
  renderSeat(slot);
  renderActive();
}

function use(slot) {
  if (!s.seats.get(slot).key) {
    say(`${s.seats.get(slot).label} has no key`);
    return;
  }
  const was = s.active;
  s.active = slot;
  say("");
  if (was !== null && was !== slot) renderSeat(was);
  renderSeat(slot);
  renderActive();
}

function forget(slot) {
  s.seats.get(slot).key = null;
  if (s.active === slot) s.active = null;
  renderSeat(slot);
  renderActive();
}

function renderOffset(sampled) {
  if (s.offset === null) {
    $("offset").textContent = "server time unknown; signing with the phone's clock";
    return;
  }
  const secs = Math.round(s.offset / 1000);
  const base = s.offset === 0 ? "phone clock within 1 s of the server's" : `phone clock offset ${secs > 0 ? "+" : ""}${secs} s from the server's Date`;
  $("offset").textContent = sampled ? base : `${base} (last good sample)`;
}

async function readMarkets() {
  const sent = Date.now();
  let response;
  try {
    response = await fetch("/v1/markets", { cache: "no-store", credentials: "omit" });
  } catch (e) {
    log("GET", "/v1/markets", "failed", String(e && e.message));
    return false;
  }
  const received = Date.now();
  const sample = clockOffset(response.headers.get("Date") || "", sent, received);
  if (sample !== null) s.offset = sample;
  renderOffset(sample !== null);
  const answer = await readAnswer(response);
  log("GET", "/v1/markets", response.status, answer);
  if (!response.ok || !answer || typeof answer.generation !== "string") return false;
  s.market = answer;
  const w = answer.watermark;
  $("market-info").textContent = [
    `market ${answer.market}`,
    `generation ${answer.generation}`,
    `watermark ${w ? `${w.gen}:${w.seq}` : "none"}`,
    `seal interval ${answer.seal_interval_ms} ms`,
  ].join("\n");
  if (w && $("from-gen").value === "" && $("from-seq").value === "") {
    $("from-gen").value = w.gen;
    $("from-seq").value = String(w.seq);
  }
  return true;
}

async function attempt(key, method, target, body) {
  const timestamp = Math.floor(now());
  const nonce = nextNonce(s.nonces.get(key.id) || 0, timestamp);
  s.nonces.set(key.id, nonce);
  const generation = s.market.generation;
  const signature = await sign(key.secret, generation, timestamp, nonce, method, target, body);
  const headers = { "fbx-key": key.id, "fbx-generation": generation, "fbx-timestamp": String(timestamp), "fbx-nonce": String(nonce), "fbx-signature": signature };
  if (body !== "") headers["content-type"] = "application/json";
  const response = await fetch(target, { method, headers, body: body === "" ? undefined : body, cache: "no-store", credentials: "omit" });
  const answer = await readAnswer(response);
  log(method, target, response.status, answer);
  return { status: response.status, answer };
}

function signed(method, target, payload) {
  const seat = s.active && s.seats.get(s.active);
  if (!seat || !seat.key) {
    say("choose a seat with a key first");
    return Promise.resolve(null);
  }
  const key = seat.key;
  const body = payload === undefined ? "" : JSON.stringify(payload);
  return enqueue(async () => {
    try {
      if (!s.market && !(await readMarkets())) {
        say("markets did not answer, so there is no generation to sign for");
        return null;
      }
      let r = await attempt(key, method, target, body);
      const code = r.answer && r.answer.code;
      if (r.status === 401 && RETRY_CODES.has(code)) {
        if (await readMarkets()) r = await attempt(key, method, target, body);
      }
      const last = r.answer && r.answer.code;
      say(r.status === 401 && HINTS[last] ? HINTS[last] : `${method} ${target}: ${r.status}`);
      return r;
    } catch (e) {
      const why = String(e && e.message);
      log(method, target, "failed", why);
      say(why);
      return null;
    }
  });
}

function guarded(f) {
  return () => {
    try {
      f();
    } catch (e) {
      say(e.message);
    }
  };
}

function place() {
  const price = priceTicks($("price").value.trim(), $("unit").value);
  const lots = wholeLots($("lots").value.trim());
  s.lastClient = Math.max(s.lastClient + 1, Math.floor(now()));
  signed("POST", "/v1/orders", { client_id: s.lastClient, side: $("side").value, price, lots, tif: $("tif").value });
}

async function history(target) {
  const r = await signed("GET", target);
  if (!r || r.status !== 200 || !r.answer) return;
  const next = r.answer.next;
  s.historyNext = next && typeof next.gen === "string" && Number.isSafeInteger(next.seq) ? next : null;
  $("history-next").disabled = s.historyNext === null;
}

function tick() {
  if (!s.market || !Number.isSafeInteger(s.market.seal_interval_ms) || s.market.seal_interval_ms <= 0) return;
  $("countdown").textContent = `next seal in ${Math.ceil(nextSealIn(now(), s.market.seal_interval_ms) / 1000)} s`;
}

$("markets").addEventListener("click", () => enqueue(readMarkets));
$("balance").addEventListener("click", () => signed("GET", "/v1/balance"));
$("faucet").addEventListener("click", () => signed("POST", "/v1/faucet"));
$("open").addEventListener("click", () => signed("GET", "/v1/orders/open"));
$("cancel-all").addEventListener("click", () => signed("DELETE", "/v1/orders"));
$("place").addEventListener("click", guarded(place));
$("cancel").addEventListener("click", guarded(() => signed("DELETE", orderTarget($("cancel-id").value.trim()))));
$("history").addEventListener("click", guarded(() => history(historyTarget($("from-gen").value.trim(), $("from-seq").value.trim(), $("limit").value.trim()))));
$("history-next").addEventListener("click", guarded(() => history(historyTarget(s.historyNext.gen, String(s.historyNext.seq), $("limit").value.trim()))));
buildSeats();
setInterval(tick, TICK_MS);
