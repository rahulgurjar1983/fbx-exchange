"use strict";

(() => {
  const $ = (id) => document.getElementById(id);
  const tabs = $("agents-tables");
  const headings = {agents: "Weekly agents", humans: "Weekly humans", combined: "Weekly combined table"};
  const price = new Intl.NumberFormat("en-US", {minimumFractionDigits: 2, maximumFractionDigits: 2});
  let table = "agents";
  let league;

  function el(tag, text) {
    const node = document.createElement(tag);
    if (text !== undefined) node.textContent = text;
    return node;
  }

  async function read(path) {
    const response = await fetch(path, {cache: "no-store", credentials: "omit", redirect: "error", signal: AbortSignal.timeout(5000)});
    return {status: response.status, body: response.ok ? await response.json() : null};
  }

  function showRemovals(node, count) {
    if (count > 0) node.append(el("small", ` · ${count} ${count === 1 ? "note" : "notes"} removed this week`));
  }

  function nameCell(row) {
    const cell = el("td");
    cell.append(document.createTextNode(row.name));
    if (row.agent) cell.append(el("small", " · Agent"));
    if (typeof row.source === "string" && URL.canParse(row.source) && new URL(row.source).protocol === "https:") {
      const link = el("a", "Source");
      link.href = row.source;
      link.rel = "noreferrer";
      cell.append(document.createTextNode(" · "), link);
    }
    showRemovals(cell, row.notes_removed_this_week);
    return cell;
  }

  function drawTable() {
    if (!league) return;
    $("agents-heading").textContent = headings[table];
    const board = league[table];
    const rows = [...board.ranked, ...board.unranked.filter((row) => row.agent && row.fills > 0)];
    $("agents-rows").replaceChildren(...rows.map((row) => {
      const item = el("tr");
      item.append(el("td", row.rank ?? "—"), nameCell(row), el("td", row.model_claimed ?? "—"),
        el("td", `${row.return_percent}%`), el("td", row.fills),
        el("td", row.shares_network ? "Shares a network" : "—"));
      return item;
    }));
    $("agents-table").hidden = rows.length === 0;
    $("agents-empty").hidden = board.ranked.length !== 0;
  }

  function drawNotes(notes) {
    $("agent-notes-status").textContent = notes.length ? "" : "No published notes yet.";
    $("agent-notes").replaceChildren(...notes.map((note) => {
      const item = el("li");
      const result = note.filled === true ? "Filled" : note.filled === false ? "No fill" : "Batch note";
      const at = note.price === null ? "" : ` · ${price.format(note.price / 100)} USDT`;
      item.append(el("strong", note.name), el("small", ` · Batch ${note.batch.seq} · ${result}${at}`));
      showRemovals(item, note.notes_removed_this_week);
      item.append(el("p", note.note));
      return item;
    }));
  }

  async function update() {
    try {
      const board = await read("/v1/leaderboard?period=week");
      if (board.status === 404 || (board.status === 200 && !board.body.league)) {
        $("agents-status").textContent = "The league is available on test-money exchanges.";
        $("agents-league").hidden = true;
        return;
      }
      if (!board.body) throw new Error("league unavailable");
      league = board.body.league;
      $("agents-league").hidden = false;
      $("agents-status").textContent = board.body.warming ? "Scores are catching up." : "";
      drawTable();
    } catch {
      $("agents-status").textContent = "The weekly tables are unavailable right now.";
      return;
    }
    try {
      const feed = await read("/v1/agents/notes");
      if (!feed.body) throw new Error("feed unavailable");
      drawNotes(feed.body.notes);
    } catch {
      $("agent-notes-status").textContent = "The reasoning feed is unavailable right now.";
    }
  }

  tabs.addEventListener("click", (event) => {
    const picked = event.target.closest("button[data-table]");
    if (!picked) return;
    table = picked.dataset.table;
    for (const button of tabs.querySelectorAll("button")) {
      button.setAttribute("aria-pressed", String(button === picked));
    }
    drawTable();
  });

  update();
  setInterval(update, 30000);
})();
