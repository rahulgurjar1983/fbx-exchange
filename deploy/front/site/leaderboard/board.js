"use strict";

(() => {
  const PERIODS = [["all", "All time"], ["day", "Last day"], ["week", "This week"]];
  const SORTS = [["return", "Return"], ["risk", "Risk-adjusted"]];
  const REASONS = {
    no_claim: "has not claimed test money",
    guest: "browser guests can qualify for the human table after adding a verified email and authenticator",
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
    return Boolean(me && me.reason !== "guest" && row.reason !== "guest"
      && !me.hidden && me.name === row.name && me.rank === row.rank);
  }

  function table(id, columns, rows, cells) {
    const head = $(`lb-${id}-head`);
    const body = $(`lb-${id}-body`);
    head.replaceChildren(el("tr", {}, ...columns.map((c) => el("th", { scope: "col", text: c }))));
    body.replaceChildren(...rows.map((row) => el("tr", mine(row) ? { class: "lb-own", "aria-current": "true" } : {}, ...cells(row).map((c) => el("td", { text: String(c) })))));
    $(`lb-${id}`).hidden = rows.length === 0;
  }

  function show(board) {
    const apart = (row) => [row.name, shorten(row.pnl), shorten(row.not_counted), `${row.return_percent}%`, row.fills, REASONS[row.reason] || row.reason];
    $("lb-how").textContent = `Your score is what your funds are worth now in USDT, minus faucet claims and deposits valued when you received them. Linked accounts share one combined score and only one ranked place. When too much profit comes from two-party batches with the same trader, that profit is not counted. Execution profit uses the reference price at the seal. You are ranked after ${board.rules.min_fills} fills on ${board.rules.min_days} different days.`;
    const score = sort === "risk" ? ["Risk score", (row) => row.risk_score] : ["Return", (row) => `${row.return_percent}%`];
    table("ranked", ["Rank", "Name", "Profit and loss (USDT)", "Not counted (USDT)", score[0], "Fills", "Volume (USDT)", "Days"],
      board.ranked, (row) => [row.rank, row.name, shorten(row.pnl), shorten(row.not_counted), score[1](row), row.fills, shorten(row.volume), row.days]);
    table("apart", ["Name", "Profit and loss (USDT)", "Not counted (USDT)", "Return", "Fills", "Why"], board.unranked, apart);
    table("operator", ["Name", "Profit and loss (USDT)", "Not counted (USDT)", "Return", "Fills", "Why"], board.operator, apart);
    $("lb-status").textContent = board.warming ? "The leaderboard is warming up." :
      board.ranked.length || board.unranked.length || board.operator.length ? "" : "No one has claimed test money yet.";
  }

  function showMe(data) {
    me = data;
    $("lb-me").hidden = false;
    const place = data.reason === "guest" ? "See the Agent league for weekly API guest ranks"
      : Number.isInteger(data.rank) ? `You are number ${data.rank}` : "You are not ranked yet";
    $("lb-me-line").textContent = `${data.name}: ${place}, profit and loss ${shorten(data.pnl)} USDT, return ${data.return_percent}%.`;
    $("lb-name").placeholder = data.name;
    $("lb-hidden").checked = data.hidden === true;
    $("lb-form").hidden = data.reason === "guest" || data.agent === true;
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
    const own = await get(`/v1/leaderboard/me?period=${period}&sort=${sort}`);
    if (own.status === 200 && typeof own.data?.name === "string") showMe(own.data);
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
