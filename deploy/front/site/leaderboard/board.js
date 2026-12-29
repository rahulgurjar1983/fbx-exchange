"use strict";

(() => {
  const PERIODS = [["all", "All time"], ["day", "Last day"], ["week", "Last week"]];
  const SORTS = [["return", "Return"], ["risk", "Risk-adjusted"]];
  const REASONS = {
    no_claim: "has not claimed test money",
    never_traded: "has not traded",
    needs_fills: "needs more fills",
    needs_days: "needs fills on more days",
    inactive: "no fills in this period",
    operator: "operator",
  };
  const REFRESH_MS = 30000;
  let period = "all";
  let sort = "return";
  let me = null;
  let timer = null;

  const $ = (id) => document.getElementById(id);

  function el(tag, props, ...children) {
    const node = document.createElement(tag);
    for (const [key, value] of Object.entries(props || {})) {
      if (key === "text") node.textContent = value;
      else if (key === "on") for (const [name, fn] of Object.entries(value)) node.addEventListener(name, fn);
      else node.setAttribute(key, value);
    }
    node.append(...children);
    return node;
  }

  async function get(path) {
    const r = await fetch(path, { credentials: "same-origin", cache: "no-store", headers: { Accept: "application/json" } });
    let data = null;
    try {
      data = await r.json();
    } catch (e) {
      data = null;
    }
    return { status: r.status, data };
  }

  function shorten(text) {
    return typeof text === "string" ? text.replace(/(\.\d\d)\d*$/, "$1") : "";
  }

  function choices(host, list, current, pick) {
    host.replaceChildren(...list.map(([value, words]) => el("button", {
      type: "button", text: words, "aria-pressed": String(value === current), on: { click: () => pick(value) },
    })));
  }

  function mine(row) {
    return Boolean(me && ((Number.isInteger(me.rank) && me.rank === row.rank) || (!Number.isInteger(row.rank) && me.name === row.name)));
  }

  function table(id, columns, rows, cells) {
    const head = $(`lb-${id}-head`);
    const body = $(`lb-${id}-body`);
    head.replaceChildren(el("tr", {}, ...columns.map((c) => el("th", { scope: "col", text: c }))));
    body.replaceChildren(...rows.map((row) => el("tr", mine(row) ? { class: "lb-own", "aria-current": "true" } : {}, ...cells(row).map((c) => el("td", { text: String(c) })))));
    $(`lb-${id}`).hidden = rows.length === 0;
  }

  function show(board) {
    const apart = (row) => [row.name, shorten(row.pnl), `${row.return_percent}%`, row.fills, REASONS[row.reason] || row.reason];
    $("lb-how").textContent = `Your score is what your funds are worth now in USDT, with BTC at the current reference price, minus everything the faucet gave you, counting each claimed BTC at the price when you claimed it, so holding it through a price move is your trading result. You are ranked after ${board.rules.min_fills} fills on ${board.rules.min_days} different days; the main table is return on what you claimed, and the risk-adjusted one is profit over your worst drawdown.`;
    const score = sort === "risk" ? ["Risk score", (row) => row.risk_score] : ["Return", (row) => `${row.return_percent}%`];
    table("ranked", ["Rank", "Name", "Profit and loss (USDT)", score[0], "Fills", "Volume (USDT)", "Days"],
      board.ranked, (row) => [row.rank, row.name, shorten(row.pnl), score[1](row), row.fills, shorten(row.volume), row.days]);
    table("apart", ["Name", "Profit and loss (USDT)", "Return", "Fills", "Why"], board.unranked, apart);
    table("operator", ["Name", "Profit and loss (USDT)", "Return", "Fills", "Why"], board.operator, apart);
    $("lb-status").textContent = board.ranked.length || board.unranked.length || board.operator.length ? "" : "No one has claimed test money yet.";
  }

  function showMe(data) {
    me = data;
    $("lb-me").hidden = false;
    const place = Number.isInteger(data.rank) ? `You are number ${data.rank}` : "You are not ranked yet";
    $("lb-me-line").textContent = `${data.name}: ${place}, profit and loss ${shorten(data.pnl)} USDT, return ${data.return_percent}%.`;
    $("lb-name").placeholder = data.name;
    $("lb-hidden").checked = data.hidden === true;
  }

  async function load() {
    const board = await get(`/v1/leaderboard?period=${period}&sort=${sort}`);
    if (board.status === 404) {
      $("lb-status").textContent = "There is no leaderboard on this exchange.";
      for (const id of ["ranked", "apart", "operator", "me"]) $(`lb-${id}`).hidden = true;
      return;
    }
    if (board.status !== 200 || !board.data) {
      $("lb-status").textContent = "The leaderboard is not available now; it will try again shortly.";
      return;
    }
    const own = await get(`/v1/leaderboard/me?period=${period}`);
    if (own.status === 200 && own.data) showMe(own.data);
    else me = null;
    show(board.data);
    if (!me) $("lb-me").hidden = true;
  }

  function again() {
    if (timer) clearTimeout(timer);
    timer = setTimeout(() => load().finally(again), REFRESH_MS);
  }

  function pick() {
    choices($("lb-periods"), PERIODS, period, (value) => {
      period = value;
      pick();
      load();
    });
    choices($("lb-sorts"), SORTS, sort, (value) => {
      sort = value;
      pick();
      load();
    });
  }

  async function save(event) {
    event.preventDefault();
    const status = $("lb-form-status");
    const session = await get("/v1/session");
    if (session.status !== 200 || !session.data) {
      status.textContent = "Sign in to the exchange first.";
      return;
    }
    const body = { hidden: $("lb-hidden").checked };
    const name = $("lb-name").value.trim();
    if (name) body.name = name;
    const r = await fetch("/v1/leaderboard/me", {
      method: "POST",
      credentials: "same-origin",
      cache: "no-store",
      headers: { Accept: "application/json", "Content-Type": "application/json", "X-CSRF-Token": session.data.csrf },
      body: JSON.stringify(body),
    });
    let data = null;
    try {
      data = await r.json();
    } catch (e) {
      data = null;
    }
    status.textContent = r.status === 200 ? "Saved." : (data && data.message) || "That did not work; try again.";
    if (r.status === 200) {
      $("lb-name").value = "";
      load();
    }
  }

  pick();
  $("lb-form").addEventListener("submit", save);
  load().finally(again);
})();
