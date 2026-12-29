"use strict";

(() => {
  const REFRESH_MS = 10000;
  const TRADES = 10;
  const CANDLES = 12;

  const $ = (id) => document.getElementById(id);

  function usdt(ticks) {
    const n = BigInt(ticks);
    return `${n / 100n}.${String(n % 100n).padStart(2, "0")}`;
  }

  function btc(lots) {
    const text = String(lots);
    if (!/^\d+$/.test(text)) return text;
    const n = BigInt(text);
    return `${n / 10000n}.${String(n % 10000n).padStart(4, "0")}`;
  }

  function when(time) {
    return String(time).replace("T", " ").replace(/\.\d+Z$|Z$/, "");
  }

  function row(cells, cls) {
    const tr = document.createElement("tr");
    if (cls) tr.className = cls;
    for (const text of cells) {
      const td = document.createElement("td");
      td.textContent = text;
      tr.append(td);
    }
    return tr;
  }

  function fill(id, rows, empty, width) {
    const body = $(id).querySelector("tbody");
    if (rows.length) {
      body.replaceChildren(...rows);
      return;
    }
    const tr = document.createElement("tr");
    const td = document.createElement("td");
    td.colSpan = width;
    td.textContent = empty;
    tr.append(td);
    body.replaceChildren(tr);
  }

  async function read(path) {
    const answer = await fetch(path, { headers: { Accept: "application/json" } });
    if (!answer.ok) throw new Error(`${path} answered ${answer.status}`);
    return answer.json();
  }

  function levels(list, side) {
    return list.slice(0, 1).map((l) => row([side, usdt(l.price), btc(l.size)]));
  }

  async function load() {
    try {
      const [trades, book, candles] = await Promise.all([
        read(`/v1/trades?limit=${TRADES}`),
        read("/v1/book?depth=1"),
        read(`/v1/candles?interval=1h&limit=${CANDLES}`),
      ]);
      fill("mk-trades", trades.trades.map((t) => row([when(t.time), usdt(t.price), btc(t.volume)])), "No trades yet.", 3);
      fill("mk-book", [...levels(book.asks, "Sell"), ...levels(book.bids, "Buy")], "The book is empty.", 3);
      fill("mk-candles", candles.candles.map((c) => row([when(c.start), usdt(c.open), usdt(c.high), usdt(c.low), usdt(c.close), btc(c.volume)])), "No candles yet.", 6);
      $("mk-status").textContent = `Updated ${new Date().toISOString().slice(11, 19)} UTC.`;
    } catch (error) {
      $("mk-status").textContent = "The market is not available now. This page tries again soon.";
    }
  }

  load();
  setInterval(load, REFRESH_MS);
})();
