"use strict";

(() => {
  const REFRESH_MS = 10000;
  const HOUR_MS = 60 * 60 * 1000;
  const TRADES = 10;
  const CANDLES = 48;
  const SVG = "http://www.w3.org/2000/svg";

  const $ = (id) => document.getElementById(id);
  const chart = $("mk-chart");
  let hours = [];
  let chartWidth = 0;

  function usdt(ticks) {
    const n = BigInt(ticks);
    return `${n / 100n}.${String(n % 100n).padStart(2, "0")}`;
  }

  function btc(lots) {
    const n = BigInt(lots);
    return `${n / 10000n}.${String(n % 10000n).padStart(4, "0")}`;
  }

  function row(cells) {
    const tr = document.createElement("tr");
    for (const value of cells) {
      const td = document.createElement("td");
      td.append(value);
      tr.append(td);
    }
    return tr;
  }

  function fill(id, rows) {
    $(id).tBodies[0].replaceChildren(...rows);
  }

  function note(id, words) {
    const line = $(`${id}-note`);
    line.textContent = words;
    line.hidden = !words;
  }

  async function read(path) {
    const answer = await fetch(path, { headers: { Accept: "application/json" } });
    if (!answer.ok) throw new Error(`${path} answered ${answer.status}`);
    return answer.json();
  }

  function tradesView({ trades }) {
    fill("mk-trades", trades.map((trade) => row([
      trade.time.slice(5, 19).replace("T", " "), usdt(trade.price), btc(trade.volume),
    ])));
    $("mk-trades").hidden = !trades.length;
    note("mk-trades", trades.length ? "" : "No trades yet.");
  }

  function bookSide(id, levels, max) {
    fill(id, levels.map((level) => {
      const bar = document.createElement("progress");
      bar.max = max;
      bar.value = Number(level.size);
      bar.setAttribute("aria-hidden", "true");
      const size = document.createElement("span");
      size.className = "mk-size";
      size.append(btc(level.size), bar);
      return row([usdt(level.price), size]);
    }));
    $(id).hidden = !levels.length;
    $(`${id}-note`).hidden = !!levels.length;
  }

  function bookView({ bids, asks }) {
    const max = Math.max(1, ...[...bids, ...asks].map((level) => Number(level.size)));
    bookSide("mk-bids", bids, max);
    bookSide("mk-asks", asks, max);
    $("mk-book").hidden = false;
    note("mk-book", "");
  }

  function candleHours(candles) {
    const current = Math.floor(Date.now() / HOUR_MS) * HOUR_MS;
    const byStart = new Map(candles.map((candle) => [Date.parse(candle.start), candle]));
    return Array.from({ length: CANDLES }, (_, i) => {
      const start = current - (CANDLES - 1 - i) * HOUR_MS;
      return { start: new Date(start).toISOString(), candle: byStart.get(start) };
    });
  }

  function candleRow({ start, candle }) {
    const hour = document.createElement("th");
    hour.scope = "row";
    hour.textContent = start.slice(0, 16).replace("T", " ");
    const tr = candle
      ? row([usdt(candle.open), usdt(candle.high), usdt(candle.low), usdt(candle.close), btc(candle.volume)])
      : row(["No trades in this hour"]);
    if (!candle) tr.firstChild.colSpan = 5;
    tr.prepend(hour);
    return tr;
  }

  function svgNode(tag, attrs, text) {
    const node = document.createElementNS(SVG, tag);
    for (const [name, value] of Object.entries(attrs)) node.setAttribute(name, value);
    if (text) node.textContent = text;
    return node;
  }

  function drawChart(width) {
    const candles = hours.flatMap(({ candle }) => candle ? [candle] : []);
    if (!candles.length || !width) return;
    chartWidth = width;
    const height = 200;
    const top = 12;
    const bottom = 174;
    const low = Math.min(...candles.map((candle) => candle.low));
    const high = Math.max(...candles.map((candle) => candle.high));
    const min = low === high ? Math.max(0, low - 1) : low;
    const max = low === high ? high + 1 : high;
    const left = usdt(max).length * 8 + 8;
    const right = width - 2;
    const slot = (right - left) / CANDLES;
    const y = (price) => top + (max - price) / (max - min) * (bottom - top);
    const axis = { class: "mk-axis", fill: "currentColor" };
    const svg = svgNode("svg", { viewBox: `0 0 ${width} ${height}`, height, role: "img",
      "aria-labelledby": "mk-svg-title", "aria-describedby": "mk-chart-note" });
    svg.append(svgNode("title", { id: "mk-svg-title" }, "48-hour candlestick chart"));
    for (const price of new Set([max, Math.round((min + max) / 2), min])) {
      svg.append(
        svgNode("line", { x1: left, x2: right, y1: y(price), y2: y(price), class: "mk-gridline", stroke: "currentColor" }),
        svgNode("text", { ...axis, x: left - 6, y: y(price), "text-anchor": "end", dy: "0.35em" }, usdt(price)),
      );
    }
    svg.append(
      svgNode("text", { ...axis, x: 2, y: height - 4 }, hours[0].start.slice(5, 13).replace("T", " ") + ":00"),
      svgNode("text", { ...axis, x: right, y: height - 4, "text-anchor": "end" }, hours.at(-1).start.slice(5, 13).replace("T", " ") + ":00 UTC"),
    );
    hours.forEach(({ start, candle }, index) => {
      if (!candle) return;
      const x = left + (index + 0.5) * slot;
      const { open, close, high, low } = candle;
      const falling = close < open;
      const body = Math.max(1, slot * 0.7);
      const mark = svgNode("g", { class: falling ? "mk-down" : close > open ? "mk-up" : "mk-flat", "data-hour": start });
      mark.append(
        svgNode("line", { x1: x, x2: x, y1: y(high), y2: y(low), stroke: "currentColor" }),
        svgNode("rect", { x: x - body / 2, y: Math.min(y(open), y(close)), width: body,
          height: Math.max(1, Math.abs(y(open) - y(close))), fill: falling ? "none" : "currentColor", stroke: "currentColor" }),
      );
      svg.append(mark);
    });
    chart.replaceChildren(svg);
  }

  function candlesView({ candles }) {
    hours = candleHours(candles);
    const hasTrades = hours.some(({ candle }) => candle);
    fill("mk-candles", hours.slice().reverse().map(candleRow));
    $("mk-candle-view").hidden = false;
    chart.hidden = !hasTrades;
    $("mk-chart-note").hidden = !hasTrades;
    note("mk-candle-view", hasTrades ? "" : "No trades in the last 48 hours.");
    drawChart(chart.clientWidth);
  }

  async function update(id, path, render, error) {
    try {
      render(await read(path));
      return true;
    } catch {
      $(id).hidden = true;
      note(id, error);
      return false;
    }
  }

  async function load() {
    const [trades, book, candles] = await Promise.all([
      update("mk-trades", `/v1/trades?limit=${TRADES}`, tradesView, "Could not load recent trades."),
      update("mk-book", "/v1/book?depth=2", bookView, "Could not load the order book."),
      update("mk-candle-view", `/v1/candles?interval=1h&limit=${CANDLES}`, candlesView, "Could not load hourly candles."),
    ]);
    $("mk-status").textContent = trades && book && candles
      ? `Updated ${new Date().toISOString().slice(11, 19)} UTC.`
      : "Could not load all market data. This page tries again soon.";
    setTimeout(load, REFRESH_MS);
  }

  new ResizeObserver(() => {
    if (chart.clientWidth !== chartWidth) drawChart(chart.clientWidth);
  }).observe(chart);
  load();
})();
