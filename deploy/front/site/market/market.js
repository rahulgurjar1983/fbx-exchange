"use strict";

(() => {
  const REFRESH_MS = 5000;
  const REQUEST_MS = 12000;
  const SECOND = 1000;
  const DAY = 86400;
  const OUTSIDE_MAX_AGE_MS = 10000;
  const HISTORY_PAGE = 200;
  const TRADE_ROWS = 15;
  const FILL_PAGE = 1000;
  const OUTSIDE_SAMPLES = 2000;
  const BAND_PERCENT = 5n;
  const AXIS_MIN_WIDTH = 84;
  const MAX_TIMELINE_POINTS = 30 * DAY / 60 + 1;
  const INTERVALS = { "1m": 60, "5m": 300, "1h": 3600, "1d": DAY };
  const RANGES = { "1D": DAY, "1W": 7 * DAY, "1M": 30 * DAY, All: Infinity };
  const $ = (id) => document.getElementById(id);
  const desktop = matchMedia("(min-width: 64rem)");
  const scheme = matchMedia("(prefers-color-scheme: dark)");
  const lib = window.LightweightCharts;

  let interval = "1h";
  let range = "1D";
  let history = { rows: new Map() };
  let tab = "depth";
  let market;
  let backOffUntil = 0;
  let refreshTimer;
  let refreshing = false;
  let fills = [];
  let outside = new Map();
  let chart, candleSeries, volumeSeries, outsideSeries, markers, depth, bidSeries, askSeries;
  let shownCandles = [];
  let shownOutside = new Map();
  let shownFills = new Map();
  let inspected = null;
  let followRange = true;
  let showAll = false;
  let lastBook = null;
  let axisSeen = [];

  function fixed(value, places) {
    if (value == null) return "—";
    const n = BigInt(value);
    const digits = (n < 0n ? -n : n).toString().padStart(places + 1, "0");
    return `${n < 0n ? "−" : ""}${digits.slice(0, -places)}.${digits.slice(-places)}`;
  }

  const usdt = (ticks) => fixed(ticks, 2);
  const btc = (lots) => fixed(lots, 4);
  const chunk = (time) => Math.floor(Date.parse(time) / SECOND / INTERVALS[interval]) * INTERVALS[interval];
  const stamp = (time) => time ? time.slice(5, 19).replace("T", " ") : "—";
  const signed = (value) => `${value > 0n ? "+" : ""}${fixed(value, 2)}`;

  function timeLabel(id, time, words) {
    const label = $(id);
    label.textContent = time ? words : "";
    if (time) {
      label.dateTime = time;
      label.title = time;
    } else {
      label.removeAttribute("datetime");
      label.removeAttribute("title");
    }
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

  function table(id, rows, empty, width) {
    if (!rows.length) {
      const message = row([empty]);
      message.firstChild.colSpan = width;
      rows.push(message);
    }
    $(id).tBodies[0].replaceChildren(...rows);
  }

  async function read(path, privateRead = false) {
    const answer = await fetch(path, {
      headers: { Accept: "application/json" },
      cache: "no-store",
      credentials: privateRead ? "same-origin" : "omit",
      signal: AbortSignal.timeout(REQUEST_MS),
    });
    if (privateRead && (answer.status === 401 || answer.status === 403 || answer.status === 404)) return null;
    if (answer.status === 429 || answer.status === 503) {
      const retry = Number(answer.headers.get("Retry-After")) * SECOND;
      backOffUntil = Math.max(backOffUntil, Date.now() + Math.max(retry, REFRESH_MS));
    }
    if (!answer.ok) throw new Error(`${path} answered ${answer.status}`);
    return answer.json();
  }

  function renderTicker(ticker) {
    const { last, day } = ticker;
    $("mk-last").textContent = usdt(last?.price);
    timeLabel("mk-last-at", last?.time, `${stamp(last?.time)} UTC`);
    const change = $("mk-change");
    if (day?.previous_price && last) {
      const before = BigInt(day.previous_price);
      const delta = BigInt(last.price) - before;
      const magnitude = delta < 0n ? -delta : delta;
      const percent = (magnitude * 10000n + before / 2n) / before;
      change.textContent = `${signed(delta)} (${signed(delta < 0n ? -percent : percent)}%)`;
      change.className = delta > 0n ? "mk-up" : delta < 0n ? "mk-down" : "";
    } else {
      change.textContent = "—";
      change.className = "";
    }
    $("mk-high").textContent = usdt(day?.high);
    $("mk-low").textContent = usdt(day?.low);
    $("mk-base").textContent = btc(day?.volume_lots);
    $("mk-quote").textContent = fixed(day?.volume_microusdt, 6);
    $("mk-count").textContent = day?.batches ?? "—";
    $("mk-day-at").textContent = day
      ? `24 h through ${stamp(ticker.as_of)} UTC.`
      : `24 h totals unavailable at ${stamp(ticker.as_of)} UTC.`;
  }

  function renderTrades(trades) {
    const rows = trades.slice(0, TRADE_ROWS).map((trade, i) => {
      const older = trades[i + 1]?.price;
      const direction = older == null ? "—" : trade.price > older ? "Up" : trade.price < older ? "Down" : "Flat";
      const tr = row([stamp(trade.time), usdt(trade.price), btc(trade.volume), direction]);
      tr.lastChild.className = direction === "Up" ? "mk-up" : direction === "Down" ? "mk-down" : "";
      return tr;
    });
    table("mk-trades", rows, "No trades yet.", 4);
  }

  function levels(list) {
    let total = 0n;
    return list.map((level) => {
      total += BigInt(level.size);
      return { ...level, total };
    });
  }

  function depthTable(id, list, max, tone, empty) {
    const rows = list.map((level) => {
      const tr = row([usdt(level.price), btc(level.size), btc(level.total)]);
      const bar = document.createElement("meter");
      bar.max = max;
      bar.value = Number(level.total);
      bar.setAttribute("aria-hidden", "true");
      tr.lastChild.classList.add("mk-total", tone);
      tr.lastChild.prepend(bar);
      return tr;
    });
    table(id, rows, empty, 3);
  }

  function depthData(list) {
    return list.map((level) => ({ time: level.price / 100, value: Number(level.total) / 10000 }));
  }

  function bandOf(bids, asks) {
    const bid = bids[0]?.price;
    const ask = asks[0]?.price;
    const mid = bid != null && ask != null ? (BigInt(bid) + BigInt(ask)) / 2n : BigInt(bid ?? ask ?? 0);
    return { low: mid * (100n - BAND_PERCENT) / 100n, high: mid * (100n + BAND_PERCENT) / 100n, known: bid != null || ask != null };
  }

  function outsideLine(list, word) {
    if (!list.length) return "";
    const lots = list.reduce((sum, level) => sum + BigInt(level.size), 0n);
    return `${btc(lots)} BTC ${word} outside the band (${list.length} ${list.length === 1 ? "level" : "levels"}).`;
  }

  function renderBook(book) {
    lastBook = book;
    const band = bandOf(book.bids, book.asks);
    const near = (level, side) => showAll || !band.known
      || (side === "bid" ? BigInt(level.price) >= band.low : BigInt(level.price) <= band.high);
    const bids = levels(book.bids.filter((level) => near(level, "bid")));
    const asks = levels(book.asks.filter((level) => near(level, "ask")));
    const farBids = book.bids.filter((level) => !near(level, "bid"));
    const farAsks = book.asks.filter((level) => !near(level, "ask"));
    const bid = book.bids[0]?.price;
    const ask = book.asks[0]?.price;
    $("mk-bid").textContent = usdt(bid);
    $("mk-offer").textContent = usdt(ask);
    $("mk-spread").textContent = usdt(bid != null && ask != null ? BigInt(ask) - BigInt(bid) : null);
    $("mk-book-at").textContent = book.as_of
      ? `Book from ${stamp(book.as_of)} UTC.` : "Waiting for the first public batch.";
    const max = Math.max(Number(bids.at(-1)?.total ?? 0n), Number(asks.at(-1)?.total ?? 0n), 1);
    depthTable("mk-bids", bids, max, "mk-up", "No resting bids.");
    depthTable("mk-asks", asks, max, "mk-down", "No resting offers.");
    const far = [outsideLine(farBids, "bid"), outsideLine(farAsks, "offer")].filter(Boolean);
    const control = $("mk-depth-all");
    control.hidden = !showAll && !far.length;
    control.setAttribute("aria-pressed", String(showAll));
    $("mk-depth-band").textContent = showAll ? "Showing all depth, nearest the best prices first."
      : `Showing levels within ${BAND_PERCENT}% of the middle price, nearest first. ${far.join(" ")}`.trim();
    const empty = $("mk-depth-empty");
    empty.hidden = !depth || bids.length + asks.length > 0;
    empty.textContent = "No resting depth.";
    if (depth) {
      const drawnBids = depthData(bids).reverse();
      const drawnAsks = depthData(asks);
      bidSeries.setData(drawnBids);
      askSeries.setData(drawnAsks);
      const prices = [...drawnBids, ...drawnAsks].map((point) => point.time);
      const chartBox = $("mk-depth-chart");
      chartBox.dataset.low = prices.length ? String(Math.min(...prices)) : "";
      chartBox.dataset.high = prices.length ? String(Math.max(...prices)) : "";
      depth.timeScale().fitContent();
    }
  }

  function setMarket(data, requested) {
    if (market && market.data.generation !== data.generation) {
      history = { rows: new Map() };
      outside = new Map();
      fills = [];
    }
    market = { data, requested };
    const badge = $("money");
    badge.hidden = !["mainnet", "certification"].includes(data.mode);
    badge.className = data.mode === "mainnet" ? "pill-real" : "pill-test";
    badge.textContent = data.mode === "mainnet" ? "REAL MONEY" : "TEST MONEY";
    if (data.outside) {
      outside.set(data.outside.time, Number(data.outside.price));
      if (outside.size > OUTSIDE_SAMPLES) outside.delete(outside.keys().next().value);
    }
    updateClock();
  }

  function updateClock() {
    if (!market) return;
    const { data, requested } = market;
    const elapsed = performance.now() - requested;
    const server = Date.parse(data.server_time) || Date.now() - elapsed;
    const now = server + elapsed;
    const scheduled = Date.parse(data.next_batch_at);
    const intervalMs = data.seal_interval_ms;
    const usableClock = elapsed < OUTSIDE_MAX_AGE_MS && scheduled + intervalMs >= server && intervalMs > 0;
    const left = scheduled >= now ? scheduled - now : intervalMs - (now - scheduled) % intervalMs;
    $("mk-clock").textContent = usableClock ? `${(Math.ceil(left / 100) / 10).toFixed(1)} s` : "Unavailable";
    for (const kind of ["reference", "outside"]) {
      const quote = data[kind];
      const age = quote ? (quote.age_ms ?? Math.max(0, server - Date.parse(quote.time))) + elapsed : 0;
      const current = quote && (kind === "reference" || age < OUTSIDE_MAX_AGE_MS);
      $(`mk-${kind}`).textContent = current ? quote.price : kind === "outside" && data.outside_reason !== "none" ? "Not current" : "—";
      timeLabel(`mk-${kind}-at`, current ? quote.time : null, `${Math.floor(age / SECOND)} s ago`);
    }
  }

  function palette() {
    const style = getComputedStyle(document.documentElement);
    const c = (token) => style.getPropertyValue(`--color-${token}`).trim();
    return { bg: c("surface"), text: c("text-muted"), grid: c("border"), buy: c("buy"), sell: c("sell"), ink: c("text") };
  }

  function chartColors(colors) {
    return {
      layout: { background: { color: colors.bg }, textColor: colors.text, attributionLogo: false },
      grid: { vertLines: { color: colors.grid }, horzLines: { color: colors.grid } },
      rightPriceScale: { borderColor: colors.grid, minimumWidth: AXIS_MIN_WIDTH },
      timeScale: { borderColor: colors.grid },
    };
  }

  function noteAxis() {
    if (!chart) return;
    const box = $("mk-chart");
    box.dataset.axis = JSON.stringify(axisSeen);
    box.dataset.axisWidth = String(chart.priceScale("right").width());
  }

  const axisFormat = {
    type: "custom",
    minMove: 0.01,
    formatter: (price) => {
      const text = price.toFixed(2);
      if (!axisSeen.includes(text)) {
        axisSeen = [...axisSeen, text].slice(-10);
        requestAnimationFrame(noteAxis);
      }
      return text;
    },
  };

  function candleColors(colors) {
    return { upColor: colors.buy, downColor: colors.sell, wickUpColor: colors.buy, wickDownColor: colors.sell, borderVisible: false };
  }

  function initCharts() {
    if (!lib) {
      $("mk-chart").hidden = true;
      $("mk-chart-empty").hidden = true;
      $("mk-depth-chart").hidden = true;
      $("mk-crosshair").textContent = "Chart unavailable. Open Candle data to read prices and volume.";
      $("mk-chart-keys").hidden = true;
      return;
    }
    const colors = palette();
    chart = lib.createChart($("mk-chart"), {
      ...chartColors(colors),
      autoSize: true,
      handleScroll: { vertTouchDrag: false },
      crosshair: { mode: lib.CrosshairMode.Normal },
      timeScale: { borderColor: colors.grid, timeVisible: true, secondsVisible: false, minBarSpacing: 0.01 },
    });
    const undecorated = { priceLineVisible: false, lastValueVisible: false };
    candleSeries = chart.addSeries(lib.CandlestickSeries, { ...candleColors(colors), ...undecorated, priceFormat: axisFormat });
    candleSeries.priceScale().applyOptions({ scaleMargins: { top: 0.12, bottom: 0.27 } });
    volumeSeries = chart.addSeries(lib.HistogramSeries, { ...undecorated, priceScaleId: "", priceFormat: { type: "volume" } });
    volumeSeries.priceScale().applyOptions({ scaleMargins: { top: 0.79, bottom: 0 } });
    outsideSeries = chart.addSeries(lib.LineSeries, {
      ...undecorated,
      priceFormat: axisFormat,
      color: colors.ink,
      lineWidth: 1,
      lineStyle: lib.LineStyle.Dashed,
      pointMarkersVisible: true,
      pointMarkersRadius: 2,
    });
    markers = lib.createSeriesMarkers(candleSeries, []);
    chart.subscribeCrosshairMove(({ time }) => {
      if (time !== undefined || document.activeElement !== $("mk-chart")) readCrosshair(time);
    });
    chart.subscribeClick(({ time }) => readCrosshair(time));
    const chartArea = $("mk-chart");
    chartArea.addEventListener("keydown", chartKey);
    for (const event of ["pointerdown", "wheel"]) {
      chartArea.addEventListener(event, () => { followRange = false; }, { passive: true });
    }

    depth = lib.createOptionsChart($("mk-depth-chart"), {
      ...chartColors(colors),
      autoSize: true,
      handleScroll: false,
      handleScale: false,
      localization: { precision: 2 },
    });
    const area = (color) => ({
      ...undecorated,
      lineColor: color,
      topColor: color,
      bottomColor: colors.bg,
      lineWidth: 1,
      lineType: lib.LineType.WithSteps,
      priceFormat: { type: "price", precision: 4, minMove: 0.0001 },
    });
    bidSeries = depth.addSeries(lib.AreaSeries, area(colors.buy));
    askSeries = depth.addSeries(lib.AreaSeries, area(colors.sell));
    for (const series of [bidSeries, askSeries]) {
      series.applyOptions({ autoscaleInfoProvider: (original) => {
        const info = original();
        if (info) info.priceRange.minValue = 0;
        return info;
      } });
    }
    scheme.addEventListener("change", () => {
      const next = palette();
      chart.applyOptions(chartColors(next));
      candleSeries.applyOptions(candleColors(next));
      outsideSeries.applyOptions({ color: next.ink });
      depth.applyOptions(chartColors(next));
      bidSeries.applyOptions(area(next.buy));
      askSeries.applyOptions(area(next.sell));
      renderChart();
    });
  }

  function readCrosshair(time) {
    inspected = time ?? null;
    const candle = shownCandles.find((item) => item.time === time);
    const quote = shownOutside.get(time);
    const own = shownFills.get(time);
    const text = [];
    if (time !== undefined && time !== null) text.push(`${stamp(new Date(time * SECOND).toISOString())} UTC`);
    if (candle) {
      text.push(`Open ${usdt(candle.open)} · High ${usdt(candle.high)} · Low ${usdt(candle.low)} · Close ${usdt(candle.close)} USDT · ${btc(candle.volume)} BTC`);
    }
    if (quote != null) text.push(`Outside ${quote.toFixed(2)} USDT`);
    if (own) text.push(`Your fills: ${own.count} · ${btc(own.lots)} BTC`);
    $("mk-crosshair").textContent = text.join(" · ") || "Move over the chart to see candle values.";
  }

  function chartKey(event) {
    const scale = chart.timeScale();
    const visible = scale.getVisibleLogicalRange();
    if (!visible || !["ArrowLeft", "ArrowRight", "+", "=", "-", "Home"].includes(event.key)) return;
    event.preventDefault();
    followRange = event.key === "Home";
    if (followRange) {
      scale.fitContent();
    } else if (event.key.startsWith("Arrow")) {
      const direction = event.key === "ArrowLeft" ? -1 : 1;
      if (event.shiftKey && shownCandles.length) {
        const times = shownCandles.map((candle) => candle.time);
        const current = inspected == null ? -1 : times.indexOf(inspected);
        const index = current === -1 ? times.length - 1 : Math.max(0, Math.min(times.length - 1, current + direction));
        const candle = shownCandles[index];
        const logical = scale.timeToIndex(candle.time);
        if (logical != null && (logical < visible.from || logical > visible.to)) {
          const half = (visible.to - visible.from) / 2;
          scale.setVisibleLogicalRange({ from: logical - half, to: logical + half });
        }
        chart.setCrosshairPosition(candle.close / 100, candle.time, candleSeries);
        readCrosshair(candle.time);
        $("mk-key-readout").textContent = $("mk-crosshair").textContent;
      } else {
        const offset = direction * Math.max(1, (visible.to - visible.from) / 8);
        scale.setVisibleLogicalRange({ from: visible.from + offset, to: visible.to + offset });
      }
    } else {
      const center = (visible.from + visible.to) / 2;
      const half = Math.max(1, (visible.to - visible.from) * (event.key === "-" ? 0.65 : 0.4));
      scale.setVisibleLogicalRange({ from: center - half, to: center + half });
    }
  }

  function rangeStart() {
    const now = Date.parse(market?.data.server_time) || Date.now();
    return Math.floor((now / SECOND - RANGES[range]) / INTERVALS[interval]) * INTERVALS[interval];
  }

  function candleStatus(words) {
    const status = $("mk-chart-status");
    status.hidden = !words;
    if (status.textContent !== words) status.textContent = words;
  }

  function renderChart() {
    const since = rangeStart();
    shownCandles = [...history.rows.values()].filter((c) => c.time >= since).sort((a, b) => a.time - b.time);
    shownOutside = new Map();
    for (const [time, price] of outside) {
      const start = chunk(time);
      if (start >= since) shownOutside.set(start, price);
    }
    shownFills = new Map();
    for (const fill of fills) {
      const start = chunk(fill.time);
      const own = shownFills.get(start) ?? { count: 0, lots: 0n };
      shownFills.set(start, { count: own.count + 1, lots: own.lots + BigInt(fill.lots) });
    }
    if (chart) {
      const scale = chart.timeScale();
      const visible = scale.getVisibleRange();
      const colors = palette();
      const records = new Map(shownCandles.map((c) => [c.time, c]));
      const outsideTimes = [...shownOutside.keys()];
      const times = new Set([...records.keys(), ...outsideTimes]);
      if (times.size) {
        const start = Number.isFinite(since) ? since : [...times].reduce((first, time) => Math.min(first, time), Infinity);
        const now = chunk(market?.data.server_time ?? new Date().toISOString());
        const seconds = INTERVALS[interval];
        const step = seconds * Math.max(1, Math.ceil((now - start) / MAX_TIMELINE_POINTS / seconds));
        for (let time = start; time <= now; time += step) times.add(time);
      }
      const sorted = [...times].sort((a, b) => a - b);
      candleSeries.setData(sorted.map((time) => {
        const c = records.get(time);
        return c ? { time, open: c.open / 100, high: c.high / 100, low: c.low / 100, close: c.close / 100 } : { time };
      }));
      volumeSeries.setData(shownCandles.map((c) => ({
        time: c.time,
        value: Number(c.volume) / 10000,
        color: c.close >= c.open ? colors.buy : colors.sell,
      })));
      outsideSeries.setData(outsideTimes.sort((a, b) => a - b).map((time) => ({ time, value: shownOutside.get(time) })));
      markers.setMarkers(shownCandles.flatMap(({ time }) => {
        const own = shownFills.get(time);
        return own ? [{ time, position: "belowBar", shape: "circle", color: colors.ink, text: own.count === 1 ? "Your fill" : `${own.count} fills` }] : [];
      }));
      if (followRange || !visible) scale.fitContent();
      else if (times.size && visible.from < visible.to) scale.setVisibleRange(visible);
      readCrosshair(inspected);
      requestAnimationFrame(noteAxis);
    }
    const rows = shownCandles.slice().reverse().map((c) => {
      const own = shownFills.get(c.time);
      const quote = shownOutside.get(c.time);
      return row([
        stamp(c.start), usdt(c.open), usdt(c.high), usdt(c.low), usdt(c.close), btc(c.volume),
        quote == null ? "—" : quote.toFixed(2), own ? `${own.count} (${btc(own.lots)} BTC)` : "—",
      ]);
    });
    table("mk-candles", rows, "No clearing candles in this range.", 8);
    const empty = $("mk-chart-empty");
    empty.hidden = !chart || shownCandles.length > 0 || shownOutside.size > 0;
    empty.textContent = history.error ? "Candles unavailable." : history.loading || needsOlder()
      ? "Loading candles…" : "No clearing candles in this range.";
    const older = $("mk-older");
    older.hidden = !needsOlder();
    older.disabled = !!history.loading;
    if (!history.loading && !history.error) {
      candleStatus(needsOlder()
        ? "Loading earlier candles for this range…"
        : !empty.hidden || shownCandles.length ? "" : "No clearing candles in this range.");
    }
  }

  function needsOlder() {
    return history.next != null && (range === "All" || history.oldest > rangeStart());
  }

  async function loadCandles(older = false) {
    const model = history;
    if (model.loading || (older && model.next == null) || Date.now() < backOffUntil) return;
    model.loading = true;
    $("mk-older").disabled = true;
    if (model.rows.size === 0) candleStatus("Loading candles…");
    const before = older ? `&before=${model.next}` : "";
    try {
      const answer = await read(`/v1/candles?interval=${interval}&limit=${HISTORY_PAGE}${before}`);
      if (model !== history) return;
      if (model.generation !== answer.generation) {
        model.rows.clear();
        model.oldest = undefined;
        model.next = null;
      }
      model.generation = answer.generation;
      const pageOldest = answer.candles.length ? chunk(answer.candles.at(-1).start) : undefined;
      if (older || model.oldest === undefined || pageOldest <= model.oldest) {
        model.oldest = pageOldest;
        model.next = answer.next;
      }
      for (const candle of answer.candles) {
        const time = chunk(candle.start);
        model.rows.set(time, { ...candle, time });
      }
      model.error = false;
    } catch {
      model.error = true;
      if (model === history) candleStatus("Candles could not be refreshed.");
    } finally {
      model.loading = false;
      if (model === history) renderChart();
    }
  }

  function selectIn(group, current) {
    for (const button of $(group).querySelectorAll("button")) button.setAttribute("aria-pressed", String(button === current));
  }

  $("mk-intervals").addEventListener("click", (event) => {
    const button = event.target.closest("button");
    if (!button || button.dataset.interval === interval) return;
    interval = button.dataset.interval;
    selectIn("mk-intervals", button);
    history = { rows: new Map() };
    inspected = null;
    followRange = true;
    renderChart();
    loadCandles();
  });

  $("mk-ranges").addEventListener("click", (event) => {
    const button = event.target.closest("button");
    if (!button) return;
    range = button.dataset.range;
    selectIn("mk-ranges", button);
    inspected = null;
    followRange = true;
    renderChart();
    if (needsOlder()) loadCandles(true);
  });

  $("mk-older").addEventListener("click", () => loadCandles(true));

  $("mk-depth-all").addEventListener("click", () => {
    showAll = !showAll;
    if (lastBook) renderBook(lastBook);
  });

  function showTabs() {
    for (const name of ["depth", "trades"]) {
      const active = name === tab;
      const button = $(`mk-${name}-tab`);
      const panel = $(`mk-${name}-panel`);
      button.tabIndex = active ? 0 : -1;
      button.setAttribute("aria-selected", String(active));
      panel.hidden = !desktop.matches && !active;
      if (desktop.matches) {
        panel.removeAttribute("role");
        panel.setAttribute("aria-labelledby", name === "depth" ? "mk-book-title" : "mk-trades-title");
      } else {
        panel.setAttribute("role", "tabpanel");
        panel.setAttribute("aria-labelledby", button.id);
      }
    }
  }

  function activateTab(name) {
    tab = name;
    showTabs();
    $(`mk-${tab}-tab`).focus();
    if (tab === "depth") requestAnimationFrame(() => depth?.timeScale().fitContent());
  }

  const tabs = document.querySelector(".mk-tabs");
  tabs.addEventListener("click", (event) => {
    const button = event.target.closest("button");
    if (button) activateTab(button.id.split("-")[1]);
  });
  tabs.addEventListener("keydown", (event) => {
    if (!["ArrowLeft", "ArrowRight", "Home", "End"].includes(event.key)) return;
    event.preventDefault();
    activateTab(event.key === "Home" || (event.key !== "End" && tab === "trades") ? "depth" : "trades");
  });
  desktop.addEventListener("change", showTabs);

  async function loadFills() {
    const answer = await read(`/v1/fills?limit=${FILL_PAGE}`, true).catch(() => null);
    fills = answer?.fills ?? [];
    $("mk-fills-note").hidden = answer?.next == null;
  }

  async function refresh() {
    if (document.hidden || refreshing) return;
    clearTimeout(refreshTimer);
    if (Date.now() < backOffUntil) {
      refreshTimer = setTimeout(refresh, backOffUntil - Date.now());
      return;
    }
    refreshing = true;
    const requested = performance.now();
    try {
      const results = await Promise.allSettled([
        read("/v1/markets").then((data) => setMarket(data, requested)),
        read("/v1/ticker").then(renderTicker),
        read("/v1/book?depth=2").then(renderBook).catch((error) => {
          $("mk-depth-empty").textContent = "Depth unavailable.";
          throw error;
        }),
        read(`/v1/trades?limit=${TRADE_ROWS + 1}`).then((data) => renderTrades(data.trades)),
        loadFills(),
      ]);
      await loadCandles();
      if (needsOlder()) await loadCandles(true);
      $("mk-status").textContent = results.some((result) => result.status === "rejected")
        ? "Some market data could not be refreshed."
        : `Updated ${new Date().toISOString().slice(11, 19)} UTC.`;
    } finally {
      refreshing = false;
      if (!document.hidden) refreshTimer = setTimeout(refresh, REFRESH_MS);
    }
  }

  showTabs();
  initCharts();
  document.addEventListener("visibilitychange", () => {
    if (document.hidden) clearTimeout(refreshTimer);
    else refresh();
  });
  setInterval(() => { if (!document.hidden) updateClock(); }, 100);
  refresh();
})();
