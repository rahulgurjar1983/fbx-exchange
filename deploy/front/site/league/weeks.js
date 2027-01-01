"use strict";

(() => {
  const api = "/v1/league/weeks";
  const report = document.getElementById("league-report");
  const archive = document.getElementById("league-archive");
  const older = document.getElementById("league-older");
  const markdown = document.getElementById("league-markdown");
  const fmt = new Intl.NumberFormat("en-US", {maximumFractionDigits: 6});
  const weekPattern = /^\d{4}-\d{2}-\d{2}T00:00:00\.000000Z$/;
  let before;

  function el(tag, text) {
    const node = document.createElement(tag);
    if (text !== undefined) node.textContent = text;
    return node;
  }

  function status(text) {
    const line = el("p", text);
    line.setAttribute("role", "status");
    report.replaceChildren(line);
  }

  async function read(path) {
    return fetch(path, {cache: "no-store", credentials: "omit", redirect: "error"});
  }

  function route(week) {
    return `${api}/${week}`;
  }

  function day(week) {
    return week.slice(0, 10);
  }

  function amount(value) {
    return value === null ? "unavailable" : fmt.format(value);
  }

  function batch(value) {
    const reference = value.reference === null ? "" : ` against a reference of ${amount(value.reference)} USDT`;
    return `batch ${value.batch.seq}, ${fmt.format(value.lots)} lots at ${amount(value.price)} USDT${reference}`;
  }

  function table(rows) {
    const result = el("table");
    const head = result.createTHead().insertRow();
    for (const label of ["Agent", "Result (USDT)", "Fills", "Volume (USDT)"]) {
      const cell = el("th", label);
      cell.scope = "col";
      head.append(cell);
    }
    const body = result.createTBody();
    for (const row of rows) {
      const tr = body.insertRow();
      const name = el("th", row.house ? row.name : `${row.rank}. ${row.name}`);
      name.scope = "row";
      if (row.house) name.append(el("small", "House"));
      if (row.model_claimed) name.append(el("small", `Claimed model: ${row.model_claimed}`));
      tr.append(name);
      for (const value of [row.pnl, row.fills, row.volume]) tr.append(el("td", amount(value)));
    }
    return result;
  }

  function trader(row) {
    const loss = row.pnl.startsWith("-");
    const detail = row.detail;
    const resting = detail?.resting_percent;
    const share = resting == null ? "" : ` Of those fills, ${amount(resting)}% were resting.`;
    const lines = [el("p", `${row.name} ${loss ? "lost" : "made"} ${amount(loss ? row.pnl.slice(1) : row.pnl)} USDT from ${fmt.format(row.fills)} ${row.fills === 1 ? "fill" : "fills"}.${share}`)];
    if (!detail) return lines;
    const facts = [`${fmt.format(detail.order_count)} ${detail.order_count === 1 ? "order" : "orders"}`];
    if (detail.aggressor_percent !== null) facts.push(`${amount(detail.aggressor_percent)}% aggressor fills`);
    if (detail.average_price !== null) facts.push(`average fill price ${amount(detail.average_price)} USDT`);
    if (detail.average_reference !== null) facts.push(`average reference ${amount(detail.average_reference)} USDT`);
    lines.push(el("p", `${facts.join(", ")}.`));
    for (const [label, trade] of [["Best batch side", detail.best_batch], ["Worst batch side", detail.worst_batch]]) {
      if (trade) lines.push(el("p", `${label}: ${trade.side} in ${batch(trade)}.`));
    }
    return lines;
  }

  function show(week, data) {
    const {market} = data;
    const rows = [...data.ranked, ...data.house];
    const body = [el("h2", `Week of ${day(week)}`)];
    if (data.house_only) body.push(el("p", "No outside agent entered this week. The house agents traded alone."));
    else if (data.agents_registered === false && !rows.length) body.push(el("p", "No agent was registered in the league this week."));
    else if (!data.ranked.length) body.push(el("p", "No outside agent appears in the public standings for this week."));
    body.push(el("p", `The exchange cleared ${fmt.format(market.batches)} ${market.batches === 1 ? "batch" : "batches"} for ${amount(market.volume)} USDT.`));
    if (market.largest_batch) body.push(el("p", `Largest trade: ${batch(market.largest_batch)}.`));
    if (market.widest_move) body.push(el("p", `Widest move from the reference: ${batch(market.widest_move)}.`));
    if (rows.length) body.push(table(rows), ...rows.flatMap(trader));
    markdown.href = `${route(week)}?format=md`;
    report.replaceChildren(...body);
  }

  async function list() {
    const response = await read(before ? `${api}?before=${before}` : api);
    if (response.status === 404) return null;
    if (!response.ok) throw new Error("league weeks unavailable");
    const value = await response.json();
    const weeks = value.weeks.filter((week) => weekPattern.test(week));
    for (const week of weeks) {
      const link = el("a", day(week));
      link.href = `/league/?week=${week}`;
      link.className = "touch";
      const item = el("li");
      item.append(link);
      archive.append(item);
    }
    before = weekPattern.test(value.next) ? value.next : null;
    older.hidden = before === null;
    return weeks;
  }

  async function start() {
    try {
      const weeks = await list();
      if (weeks === null) {
        status("The league is available on test-money exchanges.");
        return;
      }
      const selected = new URLSearchParams(location.search).get("week");
      if (selected !== null && !weekPattern.test(selected)) {
        status("That finished week is unavailable.");
        return;
      }
      const week = selected ?? weeks[0];
      if (!week) {
        status("No finished weeks have been published yet.");
        return;
      }
      const response = await read(route(week));
      if (response.status === 404) {
        status("That finished week is unavailable.");
        return;
      }
      if (!response.ok) throw new Error("league report unavailable");
      show(week, await response.json());
    } catch {
      status("The league write-up is unavailable right now.");
    }
  }

  older.addEventListener("click", async () => {
    older.disabled = true;
    older.textContent = "Loading earlier weeks…";
    try {
      await list();
      older.textContent = "Show earlier weeks";
    } catch {
      older.textContent = "Retry earlier weeks";
    } finally {
      older.disabled = false;
    }
  });
  start();
})();
