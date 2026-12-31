"use strict";

(() => {
  const WEEK = "/v1/leaderboard?period=week&limit=5";
  const REFRESH_MS = 30000;
  const CATCHING_UP = "Scores are still catching up after a restart.";
  const money = new Intl.NumberFormat("en-US", { minimumFractionDigits: 2, maximumFractionDigits: 2 });
  const gap = new Intl.NumberFormat("en-US", { minimumFractionDigits: 1, maximumFractionDigits: 1,
    signDisplay: "always", useGrouping: false });
  const $ = (id) => document.getElementById(id);
  const available = (market) => market?.mode === "certification" && market.faucet === true;

  function el(tag, text) {
    const node = document.createElement(tag);
    if (text !== undefined) node.textContent = text;
    return node;
  }

  function touch(href, text) {
    const link = el("a", text);
    link.href = href;
    link.className = "touch";
    return link;
  }

  function setLinks(show) {
    for (const link of document.querySelectorAll("[data-challenge-link], [data-agent-link]")) link.hidden = !show;
  }

  async function read(path) {
    try {
      return await fetch(path, {
        cache: "no-store", redirect: "error", signal: AbortSignal.timeout(5000),
        headers: { Accept: "application/json" },
      });
    } catch {
      return null;
    }
  }

  function rules(node) {
    const list = el("ul");
    list.append(
      el("li", "The bot quotes both sides of the outside price."),
      el("li", "It uses small orders, a wide gap and test money."),
      el("li", "The bot has no rank."),
    );
    node.replaceChildren(list);
  }

  function botScore(row) {
    return row ? `${money.format(Number(row.pnl))} USDT · ${row.return_percent}%` : "No score yet";
  }

  function top(week, last = false) {
    if (!week.top.length) return el("p", "No ranked challengers.");
    const list = el("ol");
    list.className = "challenge-top";
    for (const row of week.top) {
      const result = last && row.beat_bot !== null
        ? row.beat_bot ? " · Beat the bot" : row.return_percent === week.bot.return_percent ? " · Tied the bot" : " · Behind the bot"
        : "";
      const item = el("li");
      item.append(el("span", row.agent ? `${row.name} · Agent` : row.name), el("span", `${row.return_percent}%${result}`));
      list.append(item);
    }
    return list;
  }

  function scores(node, { this_week: week, bot_all_time: all }) {
    const bot = el("dl");
    bot.className = "challenge-score";
    for (const [period, row] of [["This week", week.bot], ["All time", all]]) {
      const pair = el("div");
      pair.append(el("dt", period), el("dd", botScore(row)));
      bot.append(pair);
    }
    const compared = week.bot
      ? `${week.ahead} ahead · ${week.behind} behind${week.tied ? ` · ${week.tied} tied` : ""}`
      : "The bot has no score this week.";
    node.replaceChildren(el("h2", week.bot?.name ? `Bot score · ${week.bot.name}` : "Bot score"),
      bot, el("p", compared), el("h2", "Top challengers this week"), top(week));
  }

  async function watch(scope, draw) {
    if (!scope.isConnected) return;
    const response = await read(WEEK);
    if (!scope.isConnected) return;
    if (response?.status === 404) {
      draw("absent");
      return;
    }
    const board = response?.ok ? await response.json().catch(() => null) : null;
    if (!scope.isConnected) return;
    const challenge = board?.challenge;
    draw(challenge ? (board.warming ? "warming" : "ready") : "error", challenge);
    setTimeout(() => watch(scope, draw), REFRESH_MS);
  }

  function front() {
    const block = el("section");
    block.id = "front-challenge";
    block.className = "challenge";
    block.hidden = true;
    const ruleLines = el("div");
    rules(ruleLines);
    const numbers = el("div");
    numbers.dataset.challengeScores = "";
    block.append(el("h2", "Beat the bot"), ruleLines, numbers, touch("/challenge/", "See the challenge"));
    return block;
  }

  function updateFront(frontPage, market) {
    const block = frontPage.querySelector("#front-challenge");
    if (!block) return;
    block.hidden = !available(market);
    if (block.hidden || block.dataset.watching) return;
    block.dataset.watching = "true";
    watch(block, (state, challenge) => {
      const numbers = block.querySelector("[data-challenge-scores]");
      if (state === "absent") block.remove();
      else if (state === "ready") scores(numbers, challenge);
      else if (state === "warming") {
        scores(numbers, challenge);
        numbers.prepend(el("p", CATCHING_UP));
      } else numbers.replaceChildren(el("p", "Scores are out of reach. Trying again soon."));
    });
  }

  function copy(button, value, label) {
    button.addEventListener("click", async () => {
      try {
        await navigator.clipboard.writeText(value());
        button.textContent = "Copied";
      } catch {
        button.textContent = "Select the text to copy";
      }
      setTimeout(() => { button.textContent = label; }, 2000);
    });
  }

  async function start() {
    const snippet = $("challenge-start");
    try {
      const response = await fetch("/docs/quickstart/", { redirect: "error", signal: AbortSignal.timeout(5000) });
      if (!response.ok) return;
      const doc = new DOMParser().parseFromString(await response.text(), "text/html");
      const curl = doc.getElementById("challenge-curl")?.textContent.trim();
      if (!curl) return;
      snippet.textContent += "\n" + curl;
      $("challenge-copy-start").hidden = false;
      copy($("challenge-copy-start"), () => snippet.textContent, "Copy start");
    } catch {
      return;
    }
  }

  async function share(week) {
    const section = $("challenge-share");
    const response = week.bot ? await read("/v1/leaderboard/me?period=week") : null;
    const own = response?.ok ? await response.json().catch(() => null) : null;
    if (!own?.name || own.hidden || own.warming || !own.ranked || own.week_starts_at !== week.starts_at) {
      section.hidden = true;
      return;
    }
    const delta = Number(own.return_percent) - Number(week.bot.return_percent);
    const link = new URL("/challenge/", location.origin);
    $("challenge-share-text").value = `I am ${gap.format(delta)}% against the FbatchEx bot this week — ${own.name}\n${link.href}`;
    section.hidden = false;
  }

  const page = $("challenge-page");
  if (page) {
    rules(page.querySelector("[data-bot-rules]"));
    copy($("challenge-copy-share"), () => $("challenge-share-text").value, "Copy score");
    const menu = document.querySelector(".sitemenu");
    menu.addEventListener("keydown", (event) => {
      if (event.key !== "Escape" || !menu.open) return;
      menu.open = false;
      menu.querySelector("summary").focus();
    });
    watch(page, (state, challenge) => {
      $("challenge-status").textContent = {
        absent: "There is no challenge on this exchange.",
        error: "Scores are out of reach. Trying again soon.",
        warming: CATCHING_UP,
        ready: "",
      }[state];
      if (challenge && page.hidden) start();
      page.hidden = state === "absent" || (page.hidden && !challenge);
      setLinks(!page.hidden);
      if (state === "warming") {
        scores(page.querySelector("[data-challenge-scores]"), challenge);
        $("challenge-last").replaceChildren();
        $("challenge-share").hidden = true;
      } else if (state === "ready") {
        scores(page.querySelector("[data-challenge-scores]"), challenge);
        $("challenge-last").replaceChildren(top(challenge.last_week, true));
        share(challenge.this_week);
      } else {
        page.querySelector("[data-challenge-scores]").replaceChildren();
        $("challenge-last").replaceChildren();
        $("challenge-share").hidden = true;
      }
    });
  } else if (!$("app")) {
    read("/v1/markets").then(async (response) => {
      if (response?.ok) setLinks(available(await response.json().catch(() => null)));
    });
  }

  window.fbxChallenge = { front, updateFront, setMarket: (market) => setLinks(available(market)) };
})();
