"use strict";

(() => {
  const MAX_SAFE = 9007199254740991n;
  const HISTORY_SHOWN = 1000;
  const RECENT_SHOWN = 5;
  const CSV_COLUMNS = ["generation", "sequence", "event", "side", "price_usdt", "quantity_btc", "amount", "asset", "fee_usdt", "order", "time", "details"];
  const CSV_NUMBER = /^-?\d+(\.\d+)?$/;
  const CSV_FORMULA = /^[=+\-@\t\r]/;
  const CSV_NOTHING = "Nothing to export: the page has read no history entries yet.";
  const ORDER_KINDS = new Set(["fill", "order_cancelled", "order_modified", "order_replaced", "order_expired", "fee_released", "request_queued", "request_refused"]);
  const ENDINGS = new Set(["order_cancelled", "order_expired", "order_replaced", "cancel_all"]);
  const HISTORY_KINDS = [["all", "All"], ["orders", "Orders"], ["fills", "Fills"], ["deposits", "Deposits"], ["withdrawals", "Withdrawals"], ["other", "Other"]];
  const HISTORY_NO_MATCH = "No entries match this filter and search.";
  const HISTORY_FILTER_NOTE = "The filter and search narrow this list only; Download CSV saves every entry the page has read.";
  const RECEIPT_UNREAD = "The page has not read all of your history yet, so this receipt may be missing records of this order.";
  const VIEWS = ["trade", "orders", "history", "funds", "account"];
  const NAV = [["trade", "Trade"], ["orders", "Orders"], ["history", "History"], ["funds", "Funds"], ["account", "Account"]];
  const ICONS = {
    trade: ["M4 17l5-5 4 4 7-8", "M15 8h5v5"],
    orders: ["M8 6h12M8 12h12M8 18h12", "M4 6h.01M4 12h.01M4 18h.01"],
    history: ["M12 4a8 8 0 1 0 0 16a8 8 0 1 0 0-16z", "M12 8v4l3 2"],
    funds: ["M5 6h14a2 2 0 0 1 2 2v9a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V8a2 2 0 0 1 2-2z", "M16 12.5h.01M3 10h18"],
    account: ["M12 4a4 4 0 1 0 0 8a4 4 0 1 0 0-8z", "M4 20c1.5-4 4.5-6 8-6s6.5 2 8 6"],
  };
  const LIVE_WORDS = { live: "Live", stale: "Prices not current", noref: "No reference price", outage: "Unavailable" };
  const OPERATOR_NOTE = "The exchange's operator runs a bot that places test orders on both sides, priced from Coinbase and checked against Kraken. It trades as an ordinary account on test funds, can set the batch price, and may trade with you. It can stop at any time; liquidity is never guaranteed.";
  const WAITS = "Waits until someone takes the other side. A buyer who takes it may pay up to their full limit.";
  const OUTSIDE_FRESH_MS = 10000;
  const QUICK = [[25n, "25%"], [50n, "50%"], [75n, "75%"], [100n, "Max"]];
  const TIF_WORDS = { gtc: "good till cancelled", ioc: "next batch only" };
  const IOC_HINT = "Takes part in the next batch result only, even if that batch holds or makes no trade; anything unfilled is then cancelled.";
  const REJECTS = {
    no_reference: "no reference price is available, so orders are paused",
    collar: "the price is too far from the reference",
    too_large: "the order is too large",
    zero_size: "the size is zero",
    funds: "not enough balance",
    self_trade: "it would trade with your own order",
    too_many_open: "you have too many open orders",
    too_many_orders: "you have placed the most orders the exchange takes in its window",
    unknown_account: "the account is not open",
    account_exists: "the account is already open",
    unknown_order: "no such order",
    already_filled: "the order has already filled",
    already_cancelled: "the order is already cancelled",
    already_expired: "the order has already expired",
    changed_by_fill: "a fill changed the order first",
    faucet_used: "the faucet was already claimed today",
    faucet_empty: "The faucet's test money is used up until the operators fund it. Nothing was credited; try again later.",
    faucet_closed: "The faucet is closed on this exchange; ask the operator for test funds.",
    outcome_pending: "a batch outcome is pending; try again in a moment",
    price_range: "the price is outside the market's allowed range",
    value_too_large: "the order's value (price times size) is above the market's limit",
    frozen: "your account is frozen; contact the operator",
    client_id: "this order number was already used for another request",
    book_full: "the book is full for now; cancel an open order or try again later",
    queue_full: "too many requests are waiting for this batch's outcome; try again in a moment",
    clock: "orders paused: the clock is not trusted; cancels still work",
    insufficient: "not enough balance",
    limit: "it is over a limit for today (UTC)",
    mainnet_unavailable: "this exchange does not take this request yet",
    not_enrolled: "your account is not enrolled on this exchange yet; ask the operator",
    owner_wallet: "that address is not on the owner's wallet list, or was added less than 24 hours ago",
    archive_audit_pending: "the exchange is still checking its archive, so this route stays closed; try again later",
    paused: "this is paused by the exchange; try later",
    rail_closing: "a deposit and withdrawal route is closing, so orders are not taken",
    state: "the request no longer applies: the order or withdrawal has moved on",
    withdrawal: "there is no such withdrawal",
  };
  const ORDER_REFUSED = "the exchange refused the request";
  const INVITATION = "Sign-up is by invitation, and this address cannot sign up. Check that you typed the exact address you were invited with. To ask for an invitation, use Send feedback on the sign-in page.";
  const SIGN_UP = {
    invited: {
      line: "Sign-up is by invitation for now. Use the exact address you were invited with.",
      fact: "By invitation for now. To ask for an invitation, use Send feedback and include your email address.",
    },
    open: { line: "Anyone can sign up with an email address.", fact: "Open to anyone with an email address." },
  };
  const SIGN_UP_UNKNOWN = "Sign-up can be limited to invited addresses. If you were invited, use that exact address.";
  const TEST_MONEY_LINE = "Test money only, no real funds. ";
  const APP_NEEDED = "You need an authenticator app before you start: any app that makes 6-digit codes works.";
  const TERMS_LINK = "What we keep and how to ask for deletion";
  const TERMS_PATH = "/terms/";
  const FEEDBACK_MAX = 2000;
  const FEEDBACK_SENT = "thank you; your feedback was sent";
  const FEEDBACK_REFUSED = "your feedback was not sent; try again shortly";
  const TOTP_ISSUER = "FBX";
  const PASSWORD_CHANGED = "your password is changed; your other signed-in sessions are signed out; your API keys still work";
  const PASSWORDS_DIFFER = "The two new passwords are not the same; type the same new password twice.";
  const PASSWORD_CHANGED_BUT = "your password is changed, but ";
  const PASSWORD_UNKNOWN = "The answer could not be read, so the change may have gone through. When you next sign in, try the new password first, then the old one.";
  const PASSWORD_REFRESH = "To change your password, sign in again: a password change needs a sign-in from the last few minutes.";
  const UNAVAILABLE = {
    records_unavailable: "trading paused: records unavailable",
    clock: "orders paused: the clock is not trusted; cancels still work",
    resuming: "the exchange is catching up; try again in a moment",
    opening: "your account is being opened",
    stopped: "the exchange is not answering; try again shortly",
    unavailable: "the exchange is not answering; try again shortly",
    recovering: "The exchange is being restored. Trading and transfers are closed for now.",
  };
  const STAY = "; you stay signed in";
  const RESTARTING = `the exchange is restarting${STAY}`;
  const RESTARTING_SESSION_UNKNOWN = "the exchange is restarting";
  const OUTAGE_WORDS = {
    serving: "a part of the exchange is not answering",
    starting: `the exchange is starting${STAY}`,
    standby: RESTARTING,
    resuming: "the exchange is catching up",
    paused: "trading paused: records unavailable",
    stopped: RESTARTING,
    unreachable: RESTARTING,
    recovering: "the exchange is being restored; trading and transfers are closed for now",
  };

  const FUNDS_ASSET = "BTC";
  const ASSET_BALANCE = {
    BTC: ["btc_available", "btc_reserved", "btc_held"],
    USDT: ["usdt_available", "usdt_reserved", "usdt_held"],
  };
  const RAIL_NAMES = {
    "BTC/bitcoin": "Bitcoin mainnet",
    "USDT/ethereum": "USDT on Ethereum",
    "BTC/bitcoin-testnet4": "Bitcoin testnet4",
  };
  const MAINNET_RAILS = ["BTC/bitcoin", "USDT/ethereum"];
  const STATE_WORDS = {
    paused: (name) => `${name} is paused: deposits are not credited and withdrawals are not sent until it resumes.`,
    closing: (name) => `${name} is closing: no new deposits; withdrawals continue.`,
    funding_stop: (name) => `${name} is not taking new deposits right now; withdrawals continue.`,
  };
  const REAL_DEPOSIT = "Send only BTC on the Bitcoin network to this address. Coins sent on another network are lost.";
  const REAL_OWNERS = "Withdrawals go only to a wallet on the owner's list. A wallet added to the list can be used 24 hours later.";
  const REAL_FEE = "Fee: 0 BTC. The exchange pays the network fee.";
  const NEW_ADDRESS = "This is a new address. Type its last 4 characters to confirm.";
  const UNKNOWN_SENDER = "it came from a wallet that is not on the owner's list. Contact us.";
  const UNKNOWN_STATUS = `Received, not credited: ${UNKNOWN_SENDER}`;
  const SUSPENSE_HELD = "Held by the exchange, not lost. An operator reviews held deposits.";
  const DEPOSIT_LIMIT_HELD = "A deposit that would put your total credited today over the exchange's daily cap is held, not lost.";
  const AMBIGUOUS = "Under review: custody reported this withdrawal as failed, but we could not confirm it. The amount stays held until the operators check the chain. It is not lost.";
  let MODE = null;
  const mainnet = () => MODE === "mainnet";
  const certification = () => MODE === "certification";
  const MODE_UNKNOWN = "This exchange did not say whether it holds real money, so deposits and withdrawals are not shown here. Reload later.";
  const fundsNetwork = () => (mainnet() ? "bitcoin" : "bitcoin-testnet4");
  const railName = (asset, network) => RAIL_NAMES[`${asset}/${network}`] || `${String(asset)} on ${String(network)}`;
  const fundsName = () => railName(FUNDS_ASSET, fundsNetwork());
  const FUNDS_POLL_MS = 5000;
  const FUNDS_BACKOFF_MS = 60000;
  const READ_BACKOFF_MS = 60000;
  const STATUS_PATH = "/v1/status";
  const STATUS_POLL_MS = 2000;
  const RETRY_FIRST_MS = 1000;
  const FUNDS_STALE_MS = 30000;
  const ADDRESS_WAIT_MS = 120000;
  const COPIED_MS = 2000;
  const FRONT_POLL_MS = 5000;
  const FUNDS_PAGE = 10;
  const SVG = "http://www.w3.org/2000/svg";
  const QR_CELL = 4;
  const QR_MARGIN = 4;
  const SUSPENSE = {
    below_minimum: "below the minimum",
    unassigned_address: "sent to an address that is not yours",
    wrong_asset: "the wrong coin",
    over_limit: "over the deposit limit",
    unknown_origin: "from an unknown sender",
    rail_stopped: "the route was closed",
  };
  const TESTNET_WARNING = "Testnet coins only. Testnet coins have no value. Send only BTC on the Bitcoin testnet4 network to this address. Real bitcoin sent here is lost.";
  const LOCK = "fbx-withdrawal";
  const BALANCE_FRESH_MS = 10000;
  const LIVE = new Set(["requested", "sending", "in_flight"]);
  const W_UNREADABLE = "This page cannot read its saved withdrawal, so it cannot tell whether one is waiting; reload to try again.";
  const NO_LOCKS = "This browser cannot make withdrawals safely here; use a current Chrome, Edge, Firefox or Safari.";
  const W_ADDRESS = {
    mainnet: "This is a real-bitcoin address. Only testnet4 addresses are taken here.",
    invalid: "This is not a Bitcoin testnet4 address.",
  };
  const W_ADDRESS_REAL = {
    testnet: "This is a test-network address. Only Bitcoin mainnet addresses are taken here.",
    legacy: "Use a bc1 address: older Bitcoin address types are not taken here.",
    invalid: "This is not a Bitcoin mainnet address.",
  };
  const W_FORMAT = "The amount must be a number of BTC with at most 8 decimal places.";
  const W_STALE = "Your balance is not current; wait for it to update.";
  const W_CHANGED = "Your withdrawals changed; review again.";
  const W_UNREAD = "Your withdrawals could not be read; review again.";
  const W_NOTHING = "Nothing to check";
  const W_NETWORKS = "This page cannot tell a testnet4 address from a testnet3 or signet one. Coins sent to the wrong test network are lost.";
  const W_REFUSALS = {
    address: "The exchange refused this address for Bitcoin testnet4.",
    amount: "The exchange refused this amount: it must be at least the minimum and whole satoshis.",
    insufficient: "Not enough available BTC; your balance changed. Review again.",
    limit: "Over your BTC withdrawal limit for today (UTC), or the exchange's.",
    paused: "Withdrawals of BTC are paused by the exchange; try later.",
    frozen: "Your account is frozen; contact the operator.",
    clock: "Withdrawals are paused: the exchange's clock is not trusted.",
    client_id: "This request clashed with an earlier one; start again.",
    rail: "This withdrawal route is closed.",
    rate: "Too many withdrawal requests; wait a minute.",
    cursor: "The withdrawal list could not be read from that point; reload the page.",
    expect_account: "This request was made for another account; sign in again.",
    mainnet_unavailable: "Withdrawals are not open on this exchange.",
    not_enrolled: "Your account is not enrolled for withdrawals yet; tell the operator.",
    owner_wallet: "This address is not on the owner's wallet list, or was added less than 24 hours ago.",
    archive_audit_pending: "The exchange is still checking its archive, so withdrawals stay closed; try again later.",
    rail_closing: "This withdrawal route is closing.",
    state: "Too late: the withdrawal is already being sent.",
    withdrawal: "There is no such withdrawal.",
    faucet_closed: "The faucet is closed on this exchange; test funds come from the operator.",
    book_full: "The book is full for now; try again later.",
    too_many_open: "You have the most open orders an account may hold; cancel one first.",
    too_many_orders: "You have the most orders an account may place in the window; try again later.",
    queue_full: "Too many requests are waiting for the batch's outcome; try again in a moment.",
  };
  const FUNDS_REFUSED = "The exchange refused this request.";
  const BECH32 = "qpzry9x8gf2tvdw0s3jn54khce6mua7l";
  const BASE58 = "123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz";

  const app = document.getElementById("app");
  app.setAttribute("aria-busy", "false");
  const showBusy = () => app.setAttribute("aria-busy", String(Boolean(s.writing || s.leaving)));
  const statusLine = document.getElementById("status");
  const actions = document.getElementById("actions");
  const connection = document.getElementById("connection");
  const live = document.getElementById("live");
  const topnav = document.getElementById("topnav");
  const tabs = document.getElementById("tabs");
  const barEnd = document.getElementById("bar-end");
  let trading = null;
  let shownView = "";
  let signupStep = "";

  let s = fresh();

  function fresh() {
    let end = null;
    const ended = new Promise((done) => {
      end = done;
    });
    return {
      ended,
      end,
      balanceAt: 0,
      balanceGood: "",
      balanceTimer: null,
      email: "",
      verification: null,
      csrf: null,
      guest: false,
      guestAttached: false,
      upgrading: false,
      account: null,
      opened: null,
      market: null,
      marketGood: false,
      marketAt: 0,
      marketMono: 0,
      marketSentMono: 0,
      marketSentAt: 0,
      liveTimer: null,
      outsideTimer: null,
      openCount: 0,
      orders: [],
      receipt: null,
      balance: null,
      heldAt: 0,
      freshTimer: null,
      warned: false,
      statusOrder: null,
      cursor: null,
      entries: new Map(),
      revision: 0,
      historyWhole: false,
      firstOrderCandidate: null,
      firstOrderChecked: false,
      csvUrl: null,
      known: new Set(),
      byClient: new Map(),
      pending: new Map(),
      timer: null,
      keysTimer: null,
      interval: 1000,
      sealMs: 1000,
      polling: false,
      writing: false,
      leaving: false,
      funds: null,
      outage: null,
      flight: new AbortController(),
      backoff: 0,
      rateUntil: 0,
    };
  }

  const wordFor = (table, code) => (Object.hasOwn(table, code) ? table[code] : String(code));
  const utcNow = () => new Date().toISOString().slice(11, 19);
  const utcAt = (ms) => new Date(ms).toISOString().slice(11, 19);
  const refusals = {
    order: (code) => (Object.hasOwn(REJECTS, code) ? REJECTS[code] : ORDER_REFUSED),
    funds: (code) => (code === "address" && mainnet() ? "The exchange refused this address for Bitcoin mainnet." : Object.hasOwn(W_REFUSALS, code) ? W_REFUSALS[code] : FUNDS_REFUSED),
  };
  window.fbxRefusals = refusals;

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

  function say(text, owner) {
    statusLine.textContent = text;
    actions.replaceChildren();
    s.statusOrder = owner === undefined || owner === null ? null : String(owner);
  }

  function sayWith(text, label, fn) {
    statusLine.textContent = text;
    actions.replaceChildren(el("button", { type: "button", text: label, on: { click: fn } }));
    s.statusOrder = null;
  }

  function amount(text, places) {
    if (typeof text !== "string" || !/^\d+(\.\d+)?$/.test(text)) return null;
    const [whole, frac = ""] = text.split(".");
    if (frac.length > places) return null;
    const n = BigInt(whole) * 10n ** BigInt(places) + BigInt((frac + "0".repeat(places)).slice(0, places) || "0");
    if (n <= 0n || n > MAX_SAFE) return null;
    return n;
  }

  function fixed(text, places) {
    if (typeof text !== "string" || !/^\d+(\.\d+)?$/.test(text)) return String(text);
    const [whole, frac = ""] = text.split(".");
    if (frac.length > places) return text;
    return `${BigInt(whole)}.${(frac + "0".repeat(places)).slice(0, places)}`;
  }

  const scaleOf = (asset) => (asset === "BTC" ? 8 : 6);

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
  const lotsText = (lots) => `${lots / 10000n}.${(lots % 10000n).toString().padStart(4, "0")}`;

  function exact(text, places) {
    if (typeof text !== "string" || !/^\d+(\.\d+)?$/.test(text)) return null;
    const [whole, frac = ""] = text.split(".");
    if (frac.length > places) return null;
    return BigInt(whole) * 10n ** BigInt(places) + BigInt((frac + "0".repeat(places)).slice(0, places) || "0");
  }

  function band() {
    const a = s.marketGood && s.market && s.market.accepted;
    if (!a) return null;
    const buyMax = exact(a.buy_max, 2);
    const sellMin = exact(a.sell_min, 2);
    return buyMax === null || sellMin === null ? null : { buyMax, sellMin };
  }

  const recent = (at) => at > 0 && Date.now() - at < BALANCE_FRESH_MS;

  function edge(side, b) {
    return side === "sell" ? `the lowest sell price accepted at the last published reference is ${price(b.sellMin)} USDT` : `the highest buy price accepted at the last published reference is ${price(b.buyMax)} USDT`;
  }

  function limitsOf() {
    const l = (s.market && s.market.limits) || {};
    const cost = l.cost && typeof l.cost.max === "string" ? exact(l.cost.max, 6) : null;
    const min = l.price && typeof l.price.min === "string" ? exact(l.price.min, 2) : null;
    const max = l.price && typeof l.price.max === "string" ? exact(l.price.max, 2) : null;
    return { cost, range: min === null || max === null ? null : { min, max } };
  }

  function outside(ticks) {
    const r = limitsOf().range;
    return r !== null && (ticks < r.min || ticks > r.max);
  }

  function rangeWords() {
    const r = limitsOf().range;
    return `${REJECTS.price_range}, ${price(r.min)} to ${price(r.max)} USDT`;
  }

  function capLots(ticks) {
    const max = exact(String(s.market.max_lots), 0);
    if (max === null) return null;
    const { cost } = limitsOf();
    if (cost === null) return max;
    if (ticks === null || ticks <= 0n) return null;
    const value = cost / ticks;
    return value < max ? value : max;
  }

  function mostLots(side, ticks) {
    const b = s.balance;
    if (!b || !s.market) return null;
    if (ticks !== null && outside(ticks)) return null;
    const fee = exact(String(s.market.taker_fee_micros), 0);
    if (fee === null) return null;
    const held = exact(side === "sell" ? b.btc_available : b.usdt_available, 0);
    if (held === null) return null;
    let most;
    if (side === "sell") {
      most = held / 10000n;
    } else {
      if (ticks === null || ticks <= 0n) return null;
      const spend = held - fee;
      most = spend > 0n ? spend / ticks : 0n;
    }
    const cap = capLots(ticks);
    if (cap === null) return null;
    return most < cap ? most : cap;
  }

  function fundsWords(side, ticks, most) {
    return side === "sell" ? `you can sell at most ${lotsText(most)} BTC by your last balance read` : `at ${price(ticks)} USDT you can buy at most ${lotsText(most)} BTC by your last balance read`;
  }

  function precheck(side, ticks, lots) {
    if (s.marketGood && recent(s.marketAt)) {
      if (outside(ticks)) return rangeWords();
      const { cost } = limitsOf();
      if (cost !== null && ticks * lots > cost) return `${REJECTS.value_too_large}; at ${price(ticks)} USDT the most is ${lotsText(cost / ticks)} BTC`;
      const b = band();
      if (b && ((side === "sell" && ticks < b.sellMin) || (side === "buy" && ticks > b.buyMax))) return `${REJECTS.collar}; ${edge(side, b)}`;
    }
    if (recent(s.heldAt)) {
      const most = mostLots(side, ticks);
      if (most !== null && lots > most) return `${REJECTS.funds}; ${fundsWords(side, ticks, most)}`;
    }
    return null;
  }

  function edited() {
    if (s.warned) {
      s.warned = false;
      say("");
      setText("order-outcome", "");
    }
    renderPrices();
  }

  function typedTicks() {
    const node = document.getElementById("price");
    const ticks = node ? amounts.ticks(node.value) : null;
    return ticks === null ? null : BigInt(ticks);
  }

  function watchFresh() {
    const mine = s;
    if (mine.freshTimer) clearTimeout(mine.freshTimer);
    mine.freshTimer = null;
    const now = Date.now();
    const due = [mine.marketAt, mine.heldAt, mine.balanceAt].map((at) => at + BALANCE_FRESH_MS - now).filter((left) => left > 0);
    if (!due.length) return;
    mine.freshTimer = setTimeout(() => {
      if (s === mine) renderPrices();
    }, Math.min(...due));
  }

  function outsideNow() {
    const m = s.marketGood && s.market;
    if (!m) return { kind: "stale" };
    const o = m.outside;
    if (o === null) return { kind: m.outside_reason === "none" ? "none" : "stale" };
    if (!o || typeof o.price !== "string" || !Number.isSafeInteger(o.age_ms) || o.age_ms < 0 || !s.marketSentAt) return { kind: "stale" };
    const ticks = exact(o.price, 2);
    if (ticks === null || ticks <= 0n) return { kind: "stale" };
    const age = o.age_ms + Math.max(performance.now() - s.marketSentMono, Date.now() - s.marketSentAt);
    return age < OUTSIDE_FRESH_MS ? { kind: "fresh", ticks, age } : { kind: "stale" };
  }

  function renderOutside() {
    const mine = s;
    const now = outsideNow();
    if (mine.outsideTimer) clearTimeout(mine.outsideTimer);
    mine.outsideTimer = null;
    if (now.kind === "none") {
      setText("p-outside", "Outside price: none now.");
    } else if (now.kind === "stale") {
      setText("p-outside", "Outside price not current.");
    } else {
      const whole = Math.floor(now.age / 1000);
      setText("p-outside", `Outside price ${price(now.ticks)} USDT, ${whole === 1 ? "1 second" : `${whole} seconds`} ago.`);
      const next = Math.min(1000 - (now.age % 1000), OUTSIDE_FRESH_MS - now.age);
      mine.outsideTimer = setTimeout(() => {
        if (s === mine && document.getElementById("p-outside")) renderOutside();
      }, Math.ceil(next) + 1);
    }
  }

  function renderOperator() {
    const note = document.getElementById("c-operator");
    const home = document.querySelector(".views .c1");
    if (certification() && !note && home) home.insertBefore(operatorCard(), home.querySelector(".c-how"));
    if (!certification() && note) note.remove();
  }

  function renderPrices() {
    if (!document.getElementById("p-reference")) return;
    const m = s.market;
    const side = sideOf();
    const ticks = typedTicks();
    const b = band();
    const pricesOld = s.marketGood && !recent(s.marketAt) ? ` Out of date since ${utcAt(s.marketAt)} UTC.` : "";
    if (!s.marketGood) {
      setText("p-reference", "Prices not current.");
    } else if (m.reference && typeof m.reference.price === "string" && exact(m.reference.price, 2) !== null) {
      document.getElementById("p-reference").replaceChildren(el("span", { class: "ref-words", text: "Reference price: " }),
        el("span", { class: "ref-price", text: price(exact(m.reference.price, 2)) }), ` USDT, from ${String(m.reference.time).slice(11, 19)} UTC`,
        el("span", { class: "ref-words", text: ", as last published." }), pricesOld);
    } else {
      setText("p-reference", `Reference price: none published; the exchange refuses orders while it has none.${pricesOld}`);
    }
    renderOutside();
    renderOperator();
    if (!s.marketGood) setText("p-accepted", "");
    else if (!b) setText("p-accepted", "No accepted prices are published.");
    else setText("p-accepted", side === "sell" ? `Lowest sell price accepted at the last published reference: ${price(b.sellMin)} USDT.` : `Highest buy price accepted at the last published reference: ${price(b.buyMax)} USDT.`);
    setText("f-buy", b ? `up to ${price(b.buyMax)}` : "none now");
    setText("f-sell", b ? `from ${price(b.sellMin)}` : "none now");
    const bal = s.balance;
    if (!bal || !m) {
      setText("p-spend", "");
    } else {
      const held = side === "sell" ? `Available: ${amounts.btc(bal.btc_available)} BTC.` : `Available: ${amounts.usdt(bal.usdt_available)} USDT.`;
      const old = recent(s.heldAt) ? "" : ` Balances out of date since ${utcAt(s.heldAt)} UTC.`;
      const most = mostLots(side, ticks);
      let line;
      if (ticks !== null && outside(ticks)) {
        const r = limitsOf().range;
        line = `${held} ${price(ticks)} USDT is outside the market's allowed range, ${price(r.min)} to ${price(r.max)} USDT.`;
      } else if (most === null) {
        line = `${held} Type a price to see the most you can ${side === "sell" ? "sell" : "buy"}.`;
      } else if (ticks === null) {
        line = `${held} You can sell at most ${lotsText(most)} BTC.`;
      } else {
        line = `${held} At ${price(ticks)} USDT you can ${side === "sell" ? "sell" : "buy"} at most ${lotsText(most)} BTC.`;
      }
      setText("p-spend", line + old);
    }
    if (bal) setText("balance-freshness", recent(s.balanceAt) ? "" : `Balances out of date since ${utcAt(s.balanceAt)} UTC.`);
    const pricesOff = !(s.marketGood && recent(s.marketAt));
    const fundsOff = !(bal && recent(s.heldAt));
    const off = pricesOff && fundsOff ? "prices and your balance" : pricesOff ? "prices" : fundsOff ? "your balance" : "";
    setText("p-check", off ? `Pre-check not running for ${off}: an order is sent without it, and the exchange decides.` : "");
    let note = "";
    if (b && ticks !== null && side === "buy" && ticks < b.sellMin) note = `No sell can match this price now: ${edge("sell", b)}.`;
    if (b && ticks !== null && side === "sell" && ticks > b.buyMax) note = `No buy can match this price now: ${edge("buy", b)}.`;
    setText("p-note", note);
    renderTicket();
    renderLive();
    watchFresh();
  }

  function keepMarket(mine, m, sentMono, sentAt) {
    mine.marketGood = Boolean(m && m.status === 200 && m.data && exact(String(m.data.max_lots), 0) !== null && exact(String(m.data.taker_fee_micros), 0) !== null);
    if (!mine.marketGood) return;
    mine.market = m.data;
    learnMode(m.data);
    window.fbxChallenge?.setMarket(m.data);
    mine.marketAt = Date.now();
    mine.marketMono = performance.now();
    mine.marketSentMono = sentMono;
    mine.marketSentAt = sentAt;
  }

  async function readMarket() {
    const mine = s;
    let m = null;
    const sentMono = performance.now();
    const sentAt = Date.now();
    try {
      m = await request("GET", "/v1/markets");
    } catch (e) {
      m = null;
    }
    if (s !== mine) return;
    keepMarket(mine, m, sentMono, sentAt);
    renderPrices();
  }

  async function orderRefusal(code, order) {
    const side = order.side;
    const ticks = BigInt(order.price);
    try {
      if (code === "collar") {
        await readMarket();
        const b = band();
        if (b) return `${REJECTS.collar}; ${edge(side, b)}`;
      } else if (code === "funds") {
        const mine = s;
        const r = await request("GET", "/v1/balance");
        if (s !== mine) return refusals.order(code);
        if (r.status === 200 && r.data) {
          mine.balance = r.data;
          mine.heldAt = Date.now();
        }
        const most = mostLots(side, ticks);
        if (most !== null) return `${REJECTS.funds}; ${fundsWords(side, ticks, most)}`;
      }
    } catch (e) {
      return refusals.order(code);
    }
    return refusals.order(code);
  }
  const size = (lots) => point((BigInt(lots) * 10000n).toString(), 8);

  const dropped = () => new Promise(() => {});
  const SUPERSEDED = new Error("superseded");

  async function request(method, path, body, headers, leave) {
    const mine = s;
    const live = () => s === mine && s.leaving === (leave || false);
    if (!live()) return dropped();
    const own = path === STATUS_PATH;
    const flight = mine.flight.signal;
    const signal = own ? AbortSignal.timeout(STATUS_POLL_MS) : AbortSignal.any([AbortSignal.timeout(15000), flight]);
    const init = { method, credentials: "same-origin", cache: "no-store", redirect: "error", signal, headers: { Accept: "application/json", ...(headers || {}) } };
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
      if (!own && flight.aborted) throw SUPERSEDED;
      reportFailed(method, path, 0, null, e && e.name ? e.name : "Error");
      throw e;
    }
    if (!live()) return dropped();
    let data = null;
    try {
      data = text ? JSON.parse(text) : null;
    } catch (e) {
      data = null;
    }
    const wait = r.headers.get("Retry-After");
    if (r.status >= 400 && !own && path !== "/v1/page-error") reportFailed(method, path, r.status, data && typeof data.code === "string" ? data.code : null, null);
    return { status: r.status, data, retryAfter: /^\d+$/.test(wait || "") ? Number(wait) : null };
  }

  function reportFailed(method, path, status, code, name) {
    if (window.fbxPageErrors && typeof window.fbxPageErrors.requestFailed === "function") {
      window.fbxPageErrors.requestFailed(method, path, status, code, name);
    }
  }

  function waitAfter(r, holder) {
    if (r && r.retryAfter !== null && r.retryAfter !== undefined) return Math.max(RETRY_FIRST_MS, r.retryAfter * 1000);
    holder.backoff = holder.backoff ? Math.min(READ_BACKOFF_MS, holder.backoff * 2) : RETRY_FIRST_MS;
    return holder.backoff + Math.floor(Math.random() * holder.backoff / 4);
  }

  function stateOf(r) {
    if (r && r.status === 200 && r.data && r.data.state === "serving") return "serving";
    if (r && r.status !== 200 && r.data && Object.hasOwn(OUTAGE_WORDS, r.data.state) && r.data.state !== "serving") return r.data.state;
    return "unreachable";
  }

  async function statusOf() {
    try {
      return await request("GET", STATUS_PATH);
    } catch (e) {
      return null;
    }
  }

  const unknownOutcome = (r) => r === null || (r.status >= 500 && !(r.data && r.data.outcome === "not_applied"));

  function showOutage(mine) {
    if (s !== mine || !mine.outage) return;
    const words = mine.outage.seen === null ? RESTARTING : OUTAGE_WORDS[mine.outage.seen];
    const shown = mine.outage.known ? words : words.replace(STAY, "");
    connection.textContent = `temporarily unavailable: ${shown}; retrying by itself`;
    renderLive();
  }

  function outage(r, status, resume, known) {
    const mine = s;
    if (mine.leaving) return;
    const o = mine.outage || (mine.outage = { seen: null, until: 0, timer: null, polling: false, resume: null, known: known !== false });
    if (known === false) o.known = false;
    o.until = Math.max(o.until, performance.now() + waitAfter(r, mine));
    if (resume) o.resume = resume;
    if (status !== undefined) {
      if (!observe(mine, status)) armPoll(mine, status);
      return;
    }
    showOutage(mine);
    if (o.timer === null && !o.polling) pollStatus(mine);
  }

  function armPoll(mine, r) {
    const o = mine.outage;
    if (!o || o.polling) return;
    if (o.timer) clearTimeout(o.timer);
    let wait = STATUS_POLL_MS;
    if (r && r.retryAfter !== null && r.retryAfter !== undefined) wait = Math.min(wait, r.retryAfter * 1000);
    if (o.seen === "serving") wait = Math.min(wait, Math.max(0, o.until - performance.now()));
    o.timer = setTimeout(() => pollStatus(mine), wait);
  }

  async function pollStatus(mine) {
    const o = mine.outage;
    if (s !== mine || !o) return;
    o.timer = null;
    o.polling = true;
    let r = null;
    try {
      r = await statusOf();
    } finally {
      o.polling = false;
    }
    if (s !== mine || mine.outage !== o) return;
    if (!observe(mine, r)) armPoll(mine, r);
  }

  function observe(mine, r) {
    const o = mine.outage;
    const state = stateOf(r);
    const changed = o.seen !== null && o.seen !== state;
    o.seen = state;
    if (changed) {
      mine.flight.abort();
      mine.flight = new AbortController();
    }
    if (state === "serving" && (changed || performance.now() >= o.until)) {
      resume(mine, changed);
      return true;
    }
    showOutage(mine);
    return false;
  }

  function resume(mine, changed) {
    const o = mine.outage;
    mine.outage = null;
    if (o.timer) clearTimeout(o.timer);
    connection.textContent = "";
    renderLive();
    if (o.resume) return Promise.resolve(o.resume()).then(() => changed && wake(mine));
    if (changed) wake(mine);
    readSoon(mine);
  }

  function wake(mine) {
    if (s !== mine || mine.outage) return;
    const now = performance.now();
    for (const [id, p] of mine.pending) if (p.rateUntil <= now) sendPlace(id);
  }

  function readSoon(mine) {
    const wait = Math.max(0, mine.rateUntil - performance.now());
    const read = new Promise((done) => setTimeout(() => {
      if (s === mine) refresh().then(done, done);
      else done();
    }, wait));
    return wait ? undefined : read;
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
    trading = null;
    shownView = "";
    chrome(false);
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

  function renew() {
    const old = s;
    dropCsv(old);
    s = fresh();
    old.end();
  }

  function dropCsv(state) {
    if (state.csvUrl) URL.revokeObjectURL(state.csvUrl);
    state.csvUrl = null;
  }

  function learnMode(data) {
    if (!data || typeof data !== "object") return;
    const board = document.getElementById("lb-link");
    if (board) board.hidden = data.faucet !== true;
    const mode = data.mode === "mainnet" || data.mode === "certification" ? data.mode : "unknown";
    if (MODE === mode) return;
    MODE = mode;
    window.fbxSetMoneyMode(MODE);
  }

  async function readMode() {
    const mine = s;
    const sentMono = performance.now();
    const sentAt = Date.now();
    try {
      const r = await fetch("/v1/markets", { credentials: "same-origin", cache: "no-store", redirect: "error",
        headers: { Accept: "application/json" }, signal: AbortSignal.timeout(5000) });
      if (r.ok) keepMarket(mine, { status: r.status, data: await r.json() }, sentMono, sentAt);
    } catch (e) {
      return;
    }
  }

  async function boot() {
    stop();
    renew();
    showBusy();
    let w;
    try {
      w = await kratos("GET", "/sessions/whoami");
    } catch (e) {
      return restarting(null, boot, false);
    }
    if (w.status >= 500) return restarting(w, boot, false);
    if (w.status === 200 && w.data && w.data.authenticator_assurance_level === "aal2") {
      if (!await readSession()) return;
      if (s.guest && s.guestAttached) {
        if (!await attachGuest()) return;
        return enterTrading();
      }
      await enterTrading(true);
      return;
    }
    await readMode();
    if (w.status === 200) {
      if (s.market?.guest === true && await readSession(true)) return enterTrading(true);
      await showSecondFactor();
    } else if (w.status === 403 && w.data && w.data.code === "aal" && uuid(w.data.flow)) {
      await showTotpLogin(w.data.flow);
    } else if (location.hash === "#signup" && certification() && s.market?.faucet === true) {
      showSignUp();
    } else {
      showSignIn();
    }
  }

  function restarting(r, again = boot, known = true) {
    stop();
    screen("Temporarily unavailable", el("p", { text: known ? RESTARTING : RESTARTING_SESSION_UNKNOWN }));
    outage(r, undefined, again, known);
  }

  const signUpWords = () => (s.market && Object.hasOwn(SIGN_UP, s.market.sign_up) ? SIGN_UP[s.market.sign_up] : null);

  function visitorEvent(event, view) {
    window.fbxPageErrors?.reportEvent(event, view);
  }

  function abandonSignup() {
    if (!signupStep) return;
    visitorEvent("sign_up_left", `signup-${signupStep}`);
    signupStep = "";
  }

  function showSignUp(guestRefused = false) {
    abandonSignup();
    signupStep = "email";
    visitorEvent("sign_up_opened", "sign-up");
    forgetView();
    const fields = form(signUp, field("Email", "email", "email", { autocomplete: "username", required: "" }),
      field("Password", "password", "password", { autocomplete: "new-password", required: "" }),
      alertBox(), el("button", { type: "submit", text: s.upgrading ? "Add email" : "Sign up" }));
    if (s.upgrading) {
      screen("Keep your guest account",
        el("p", { text: "Verify your email to keep your balances, orders and history. Add an authenticator when you’re ready to join the leaderboard." }),
        fields,
        el("button", { type: "button", text: "I already verified my email", on: { click: () => showSignIn(true) } }),
        el("button", { type: "button", text: "Back to trading", on: { click: () => once(enterTrading) } }));
      return;
    }
    const words = signUpWords();
    screen(guestRefused ? "Create an account" : "Sign up",
      el("aside", { role: "note", "aria-label": "Before you sign up" },
        el("p", { text: words ? words.line : SIGN_UP_UNKNOWN }),
        el("p", { class: "line" }, TEST_MONEY_LINE, el("a", { class: "touch", href: TERMS_PATH, text: TERMS_LINK })),
        el("p", { text: APP_NEEDED }),
        el("ol", { class: "steps" },
          ...["Type the code we send to your email.",
            "Sign in, add the key we show you to your app, and type the 6-digit code the app makes.",
            ...(certification() && s.market && s.market.faucet === true ? ["Get test money."] : []),
            "Place your first order."].map((text) => el("li", { text }))),
        el("p", { text: "Your sign-in details are kept apart from the trading records and cannot be rebuilt from them." }),
        el("p", { text: "If you lose your password, this account cannot be recovered yet; use Send feedback on the sign-in page to tell us. Once signed in, you can change your password on this page." }),
        el("p", { text: "If you lose your authenticator after your account opens, you can only get a new account." }),
        el("p", { text: MODE === "certification" ? "If you ask for a fresh account instead, the old account and its faucet balance are lost." : "If you ask for a fresh account instead, the old account and its balances are lost." }),
        el("p", { text: "A session lasts 24 hours; then you sign in again." })),
      fields,
      el("button", { type: "button", text: "I already have an account", on: { click: () => { say(""); showSignIn(); } } }));
    if (guestRefused) {
      const heading = app.querySelector("h2");
      heading.dataset.view = "sign-up";
      heading.tabIndex = -1;
      heading.focus();
    }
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
      if (r.status === 403 && r.data && r.data.code === "invite") return showAlert([INVITATION]);
      if (r.status === 429) return showAlert([refusedWords(r)]);
      if (r.status !== 200) return unreachable();
      signupStep = "code";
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
    if (r.status === 429) return showAlert([refusedWords(r)]);
    if (r.status !== 200) return showAlert(messages(r.data));
    s.verification = flow.data.id;
    showVerify();
    say("we sent a code to your email");
  }

  function refusedWords(r) {
    return r.data && typeof r.data.message === "string" && r.data.message ? r.data.message : "too many requests; try again later";
  }

  function showVerify() {
    signupStep = "code";
    forgetView();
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
        signupStep = "authenticator";
        showSignIn(true);
        say("your email is verified; sign in");
        return;
      }
      if (r.status === 410 || r.status === 403) {
        say("the code expired; we are sending a new one");
        return sendCode();
      }
      if (r.status === 429) return showAlert([refusedWords(r)]);
      showAlert(messages(r.data));
    } catch (e) {
      unreachable();
    }
  }

  function pace(ms) {
    if (ms === 500) return "twice a second";
    return ms === 1000 ? "once a second" : `every ${seconds(ms)}`;
  }

  function frontMarket() {
    return el("section", { class: "front-market", "aria-label": "Market now" },
      el("div", { class: "card-head" }, el("h3", { text: "BTC/USDT" }), el("p", { class: "live", id: "front-state" }, el("span", {}))),
      el("p", { class: "ref-price", id: "front-price" }),
      el("p", { id: "front-note" }),
      el("p", { id: "p-outside" }));
  }

  function renderFacts() {
    const list = document.getElementById("front-facts");
    const faucetOpen = certification() && Boolean(s.market) && s.market.faucet === true;
    const signUpFact = certification() && signUpWords() ? signUpWords().fact : "";
    const shows = `${certification()} ${faucetOpen} ${signUpFact}`;
    if (list.dataset.shows === shows) return;
    list.dataset.shows = shows;
    const item = (title, ...words) => el("li", {}, el("strong", { text: title }), el("span", {}, ...words));
    list.replaceChildren(
      ...(certification() ? [item("Test money", "It has no value, and trying it is free.")] : []),
      ...(signUpFact ? [item("Sign-up", signUpFact)] : []),
      ...(faucetOpen ? [item("After sign-up", "Claim test funds, then place orders.")] : []),
      item("API", "Read the market and trade from your own code. ", el("a", { class: "docs-link", href: "/docs/", text: "API documentation" })));
  }

  function renderFront(asked) {
    const known = s.marketGood ? refTicks() : null;
    const state = !asked || (s.marketGood && !recent(s.marketAt)) ? "stale" : !s.marketGood ? "outage" : known === null ? "noref" : "live";
    const dot = document.getElementById("front-state");
    dot.dataset.state = state;
    dot.firstChild.textContent = asked ? LIVE_WORDS[state] : "Reading prices";
    setText("front-price", known === null ? "—" : `${price(known)} USDT`);
    setText("front-note", { live: known === null ? "" : `Reference price from ${String(s.market.reference.time).slice(11, 19)} UTC.`,
      stale: asked ? `Reference price, out of date since ${utcAt(s.marketAt)} UTC.` : "Reference price: not read yet.",
      noref: "No reference price now, so orders are refused.", outage: "Not answering now. This page keeps trying." }[state]);
    setText("front-pitch", `FbatchEx collects BTC/USDT orders and matches them together${s.market ? `, ${pace(Number(s.market.seal_interval_ms))}` : " in batches"}.`);
    renderFacts();
    renderAgent();
    renderOutside();
  }

  function watchFront(front) {
    const mine = s;
    const holder = { backoff: 0 };
    const shown = () => s === mine && front.isConnected;
    const draw = (asked) => {
      renderFront(asked);
      window.fbxChallenge?.updateFront(front, mine.market);
      if (mine.marketGood && recent(mine.marketAt)) setTimeout(() => shown() && renderFront(true), mine.marketAt + BALANCE_FRESH_MS - Date.now());
    };
    const read = async () => {
      if (!shown()) return;
      const sentMono = performance.now();
      const sentAt = Date.now();
      const r = await request("GET", "/v1/markets").catch(() => null);
      if (!shown() || sentMono < mine.marketSentMono) return;
      keepMarket(mine, r, sentMono, sentAt);
      if (mine.marketGood) holder.backoff = 0;
      draw(true);
      setTimeout(read, mine.marketGood ? FRONT_POLL_MS : Math.max(FRONT_POLL_MS, waitAfter(r, holder)));
    };
    draw(mine.marketGood);
    setTimeout(read, mine.marketGood && recent(mine.marketAt) ? FRONT_POLL_MS : 0);
  }

  function showSignIn(continueSignup = false) {
    if (!continueSignup) abandonSignup();
    stop();
    forgetView();
    screen("Sign in",
      form(signIn, field("Email", "email", "email", { autocomplete: "username", required: "" }),
        field("Password", "password", "password", { autocomplete: "current-password", required: "" }),
        alertBox(), el("button", { type: "submit", text: "Sign in" })),
      s.upgrading
        ? el("button", { type: "button", text: "Back to trading", on: { click: () => once(enterTrading) } })
        : el("button", { type: "button", text: "Create an account", on: { click: () => { say(""); showSignUp(); } } }),
      ...(!s.upgrading && certification() && s.market && s.market.guest === true && s.market.faucet === true
        ? [el("button", { type: "button", id: "try-guest", text: "Try it now, no sign-up", on: { click: () => once(startGuest) } })] : []));
    if (s.upgrading) return;
    const front = el("div", { class: "front" },
      el("div", { class: "front-about" }, el("h2", { text: "Everyone in a batch gets one price" }), el("p", { id: "front-pitch" }), frontMarket()),
      app.firstChild,
      window.fbxChallenge?.front() || "",
      el("ul", { id: "front-facts", "aria-label": "Good to know" }),
      el("p", { class: "foot" },
        el("button", { type: "button", class: "linkbutton", text: "Send feedback", on: { click: () => showFeedback("sign-in") } }),
        " ",
        el("a", { class: "touch", href: TERMS_PATH, text: "About this test" })),
      frontAgent());
    app.replaceChildren(front);
    watchFront(front);
  }

  const agentTest = () => MODE === null || certification();
  const agentPromise = () => `Your bot or AI agent gets a funded key with one call and trades BTC/USDT. ${agentTest() ? "Pilot, test money only." : "Pilot."}`;
  const agentTell = () => `Read https://pilot.fbatchex.com/${["skill", "md"].join(".")} and trade on FbatchEx${agentTest() ? " (test money only)." : "."}`;

  function renderAgent() {
    setText("front-agent-promise", agentPromise());
    setText("front-agent-text", agentTell());
  }

  function frontAgent() {
    return el("div", { class: "front-agent", role: "group", "aria-label": "For bots and AI agents" },
      el("p", { id: "front-agent-promise", text: agentPromise() }),
      el("p", {}, "Tell your agent: ", el("code", { id: "front-agent-text", text: agentTell() }), " ",
        el("button", { type: "button", id: "front-agent-copy", text: "Copy", "aria-label": "Copy the text for your agent", on: { click: (e) => copyText(e.currentTarget, document.getElementById("front-agent-text").textContent) } })),
      el("p", {}, "Or run it yourself: ", el("code", { id: "front-agent-curl", text: "curl -fsS -X POST https://pilot.fbatchex.com/v1/guest" })),
      el("p", {}, el("a", { class: "touch", href: "/agents/?ref=front-agent", text: "Guide for agents" })));
  }

  async function startGuest() {
    try {
      let r = await request("POST", "/v1/guest/browser");
      if (r.status === 401) r = await request("POST", "/v1/guest/browser");
      if (r.status === 429 && r.data?.code === "faucet_rate") {
        if (document.getElementById("try-guest")) {
          say("Guests from this network are used up for today.");
          showSignUp(true);
        }
        return;
      }
      if (r.status !== 200) return say(refusedWords(r));
      forgetView();
      await enterTrading();
    } catch (e) {
      unreachable();
    }
  }

  async function attachGuest() {
    const r = await write("POST", "/v1/guest/upgrade");
    if (r.status !== 200) {
      showAlert([refusedWords(r)]);
      say(refusedWords(r));
      return false;
    }
    s.guestAttached = r.data.guest === true;
    if (!s.guestAttached) {
      s.upgrading = false;
      s.guest = false;
    }
    return true;
  }

  async function keepGuest() {
    s.upgrading = true;
    if (s.guestAttached) {
      const w = await kratos("GET", "/sessions/whoami").catch(() => null);
      if (!w || w.status >= 500) return restarting(w);
      if (w.status === 401) return showSignIn(true);
      if (w.status === 403 && w.data && w.data.code === "aal" && uuid(w.data.flow)) return showTotpLogin(w.data.flow);
      if (w.status === 200 && w.data.authenticator_assurance_level === "aal2") {
        if (await attachGuest()) return enterTrading();
        return;
      }
      return showSecondFactor();
    }
    showSignUp();
  }

  function groups(n) {
    return String(n).replace(/\B(?=(\d{3})+(?!\d))/g, ",");
  }

  function showFeedback(from) {
    const signedIn = from === "account";
    stop();
    say("");
    const counted = () => {
      showAlert([]);
      document.getElementById("feedback-count").textContent = `${value("feedback").length} of ${groups(FEEDBACK_MAX)} characters`;
    };
    screen("Send feedback",
      form(() => once(() => sendFeedback(from)),
        el("p", {}, el("label", { for: "feedback", text: "Your feedback" }),
          el("textarea", { id: "feedback", name: "feedback", maxlength: String(FEEDBACK_MAX), rows: "8", required: "", on: { input: counted } })),
        el("p", { id: "feedback-count", class: "hint", text: `0 of ${groups(FEEDBACK_MAX)} characters` }),
        signedIn
          ? el("p", {}, el("input", { type: "checkbox", id: "may-reply", name: "may-reply" }),
            el("label", { for: "may-reply", text: "You may reply to my account email" }))
          : el("p", { class: "hint", text: "You are not signed in. If you want an answer, include your email address." }),
        alertBox(), el("button", { type: "submit", text: "Send" })),
      el("button", { type: "button", text: "Back", on: { click: () => (signedIn ? once(enterTrading) : showSignIn()) } }));
  }

  async function sendFeedback(from) {
    showAlert([]);
    const signedIn = from === "account";
    const body = { message: value("feedback"), may_reply: signedIn && document.getElementById("may-reply").checked, view: from };
    let r;
    try {
      r = signedIn ? await write("POST", "/v1/feedback", body) : await request("POST", "/v1/feedback", body);
    } catch (e) {
      return unreachable();
    }
    if (r.status === 200 && r.data && r.data.received === true) {
      if (signedIn) await enterTrading();
      else showSignIn();
      say(FEEDBACK_SENT);
      return;
    }
    if (r.status === 400 || r.status === 429) return showAlert([refusedWords(r)]);
    if (r.status >= 500) return say(errorText(r));
    showAlert([FEEDBACK_REFUSED]);
  }

  async function signIn() {
    const email = value("email");
    const password = value("password");
    try {
      const flow = await kratos("GET", "/self-service/login/browser");
      if (flow.status === 429) return showAlert([refusedWords(flow)]);
      if (flow.status !== 200 || !uuid(flow.data && flow.data.id)) return unreachable();
      const r = await kratos("POST", `/self-service/login?flow=${flow.data.id}`,
        { method: "password", identifier: email, password, csrf_token: csrfOf(flow.data) });
      const error = r.data && r.data.error && r.data.error.id;
      if (r.status === 200) {
        if (s.upgrading && !await attachGuest()) return;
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
      if (r.status === 429) return showAlert([refusedWords(r)]);
      unreachable();
    } catch (e) {
      unreachable();
    }
  }

  async function stepUp() {
    let w;
    try {
      w = await kratos("GET", "/sessions/whoami");
    } catch (e) {
      return outage(null);
    }
    if (w.status >= 500) return outage(w);
    if (w.status === 403 && w.data && w.data.code === "aal" && uuid(w.data.flow)) return showTotpLogin(w.data.flow);
    if (w.status === 200 && w.data.authenticator_assurance_level === "aal2") {
      if (s.upgrading && !await attachGuest()) return;
      return enterTrading();
    }
    sessionEnded();
  }

  function sessionEnded() {
    stop();
    renew();
    showBusy();
    showSignIn();
    say("your session ended; sign in again");
  }

  async function showTotpLogin(id) {
    stop();
    forgetView();
    screen("Authenticator code",
      form(() => totpLogin(id), field("Code", "code", "text", { inputmode: "numeric", autocomplete: "one-time-code", required: "" }),
        alertBox(), el("button", { type: "submit", text: "Continue" }),
        el("button", { type: "button", id: "start-again", text: "Sign out and start again", on: { click: () => once(() => leave("signed out; sign in again")) } })));
  }

  async function totpLogin(id) {
    const code = value("code");
    try {
      const flow = await kratos("GET", `/self-service/login/flows?id=${id}`);
      if (flow.status === 429) return showAlert([refusedWords(flow)]);
      if (flow.status !== 200) return stepUp();
      const r = await kratos("POST", `/self-service/login?flow=${id}`,
        { method: "totp", totp_code: code, csrf_token: csrfOf(flow.data) });
      if (r.status === 200) {
        if (s.upgrading && !await attachGuest()) return;
        say("");
        return enterTrading();
      }
      if (r.status === 400) return showAlert(messages(r.data));
      if (r.status === 401) return leave("your sign-in expired; sign in again");
      if (r.status === 429) return showAlert([refusedWords(r)]);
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
    if (flow.status >= 500) return restarting(flow);
    if (flow.status !== 200 || !uuid(flow.data && flow.data.id)) {
      showSignIn();
      return unreachable();
    }
    const node = flow.data.ui.nodes.find((n) => n.attributes && n.attributes.id === "totp_secret_key");
    const secret = node && node.attributes.text && node.attributes.text.text;
    if (typeof secret !== "string") return s.upgrading ? stepUp() : enterTrading();
    signupStep = "authenticator";
    const id = flow.data.id;
    const traits = (flow.data.identity && flow.data.identity.traits) || {};
    const account = typeof traits.email === "string" ? traits.email : "";
    const uri = `otpauth://totp/${encodeURIComponent(TOTP_ISSUER)}:${encodeURIComponent(account)}?secret=${encodeURIComponent(secret)}&issuer=${encodeURIComponent(TOTP_ISSUER)}`;
    forgetView();
    screen("Second factor",
      el("div", { class: "phone-only" },
        el("p", { text: "Is your authenticator app on this phone? Open the key in the app, or copy the key and paste it there." }),
        el("p", {}, el("a", { class: "action", href: uri, text: "Open in my authenticator app" }))),
      el("p", { text: "Scan this QR code with your authenticator app, or type the key below into it; then enter the code it shows." }),
      qrCode(uri, "Authenticator key as a QR image", "The QR code could not be drawn; type the key instead."),
      el("p", {}, el("code", { "aria-label": "Authenticator secret", text: secret }), " ",
        el("button", { type: "button", text: "Copy key", on: { click: (e) => copyText(e.currentTarget, secret, "Copy key") } })),
      form(() => enrol(id), field("Code", "code", "text", { inputmode: "numeric", autocomplete: "one-time-code", required: "" }),
        alertBox(), el("button", { type: "submit", text: "Enrol" })),
      ...(s.upgrading ? [el("button", { type: "button", text: "Set up later", on: { click: () => once(enterTrading) } })] : []));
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
        if (!s.upgrading) return enterTrading();
        const login = await kratos("GET", "/self-service/login/browser?refresh=true&aal=aal2");
        if (login.status === 200 && login.data?.requested_aal === "aal2" && uuid(login.data.id)) return showTotpLogin(login.data.id);
        if (login.status === 429) return showAlert([refusedWords(login)]);
        if (login.status >= 500) return restarting(login);
        return unreachable();
      }
      if (r.status === 403 && r.data && r.data.code === "aal" && uuid(r.data.flow)) return showTotpLogin(r.data.flow);
      showAlert(messages(r.data));
    } catch (e) {
      unreachable();
    }
  }

  function backOff(wait) {
    return Math.min(READ_BACKOFF_MS, wait * 2);
  }

  async function startRead(path) {
    const mine = s;
    let wait = mine.interval;
    for (;;) {
      if (s !== mine || mine.leaving) return dropped();
      const r = await request("GET", path);
      if (s !== mine || mine.leaving) return dropped();
      if (r.status !== 429) return r;
      wait = backOff(wait);
      say(errorText(r));
      await new Promise((done) => setTimeout(done, wait));
    }
  }

  async function readSession(attachedGuestOnly = false) {
    const mine = s;
    for (let i = 0; i < 60; i += 1) {
      const r = attachedGuestOnly
        ? await request("GET", "/v1/session").catch(() => null)
        : await startRead("/v1/session");
      if (s !== mine || !r) return false;
      if (r.status === 200) {
        if (attachedGuestOnly && (r.data?.guest !== true || r.data.guest_email_attached !== true)) return false;
        s.csrf = r.data.csrf;
        s.account = r.data.account;
        s.opened = r.data.opened;
        s.guest = r.data.guest === true;
        s.guestAttached = r.data.guest_email_attached === true;
        return true;
      }
      if (attachedGuestOnly) return false;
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
      if (r.status >= 500) {
        restarting(r, enterTrading);
        return false;
      }
      say(errorText(r));
      return false;
    }
    return false;
  }

  async function enterTrading(sessionReady = false) {
    signupStep = "";
    stop();
    try {
      if (sessionReady !== true && !(await readSession())) return;
      const sentMono = performance.now();
      const sentAt = Date.now();
      const m = await startRead("/v1/markets");
      if (m.status >= 500) return restarting(m, enterTrading);
      if (m.status !== 200) return say(errorText(m));
      s.market = m.data;
      learnMode(m.data);
      window.fbxChallenge?.setMarket(m.data);
      s.marketGood = true;
      s.marketAt = Date.now();
      s.marketMono = performance.now();
      s.marketSentMono = sentMono;
      s.marketSentAt = sentAt;
      s.sealMs = Number(m.data.seal_interval_ms) || 1000;
      s.interval = Math.max(1000, s.sealMs);
    } catch (e) {
      return restarting(null, enterTrading);
    }
    s.cursor = s.opened;
    renderTrading();
    say("");
    await refresh(true);
    await readKeys(true);
    schedule();
    if (!s.guest) startFunds();
  }

  function stop() {
    if (s.timer) clearTimeout(s.timer);
    s.timer = null;
    if (s.keysTimer) clearTimeout(s.keysTimer);
    s.keysTimer = null;
    if (s.liveTimer) clearTimeout(s.liveTimer);
    s.liveTimer = null;
    stopFunds();
  }

  function schedule() {
    if (s.timer) clearTimeout(s.timer);
    s.timer = null;
    if (s.leaving) return;
    s.timer = setTimeout(async () => {
      await refresh();
      if (s.timer !== null) schedule();
    }, s.interval);
  }

  function seconds(ms) {
    const n = ms / 1000;
    return n === 1 ? "1 second" : `${n} seconds`;
  }

  function fact(term, id, text) {
    return el("div", {}, el("dt", { text: term }), el("dd", id ? { id } : {}, text || ""));
  }

  function choices(name, legend, options, kind) {
    return el("fieldset", { class: kind }, el("legend", { class: "vh", text: legend }),
      ...options.map(([v, words, tone], i) => el("label", tone ? { class: tone } : {},
        el("input", { type: "radio", name, value: v, ...(i === 0 ? { checked: "" } : {}), on: { change: edited } }), el("span", { text: words }))));
  }

  function card(kind, views, ...children) {
    return el("section", { class: `card ${kind}`, "aria-labelledby": `h-${kind}`, "data-views": views }, ...children);
  }

  function head(kind, words, ...extra) {
    return el("div", { class: "card-head" }, el("h3", { id: `h-${kind}` }, ...words), ...extra);
  }

  function operatorCard() {
    const note = card("c-operator", "desk orders", head("c-operator", ["Operator test liquidity"]), el("p", { id: "operator-note", text: OPERATOR_NOTE }));
    note.id = "c-operator";
    return note;
  }

  function renderTrading() {
    const m = s.market;
    const balances = el("dl", { class: "balances", "aria-label": "Balances" });
    for (const [name, id] of [["USDT available", "usdt_available"], ["USDT reserved", "usdt_reserved"],
      ["BTC available", "btc_available"], ["BTC reserved", "btc_reserved"], ["BTC held for withdrawals", "btc_held"], ["Fee reserved", "fee_reserved"]]) {
      balances.append(el("dt", { text: name }), el("dd", { "aria-label": name, id: `b-${id}`, text: "…" }));
    }
    const fee = point(String(m.taker_fee_micros), 6);
    const strip = el("div", { class: "strip", "data-views": "trade" },
      el("p", { class: "market", text: String(m.market) }),
      el("p", { id: "p-reference", "aria-label": "Reference" }),
      el("p", { id: "p-outside" }),
      el("dl", { class: "facts" },
        fact("Buy price accepted now", "f-buy"), fact("Sell price accepted now", "f-sell"),
        fact("Batch", null, `every ${seconds(s.sealMs)}`), fact("Tick · lot", null, `${m.tick} · ${m.lot}`),
        fact("Fee", null, `${fee} USDT once per order, first batch only`)));
    const ticket = form(() => once(placeFromForm),
      choices("side", "Side", [["buy", "Buy", "buy"], ["sell", "Sell", "sell"]], "seg side"),
      el("p", { class: "field-row" }, el("label", { for: "price", text: "Price" }),
        el("button", { type: "button", id: "use-ref", class: "linkbutton", text: "Reference not current", disabled: "", on: { click: useReference } })),
      el("input", { id: "price", name: "price", type: "text", inputmode: "decimal", autocomplete: "off", "aria-describedby": "p-limit p-accepted", on: { input: edited } }),
      el("div", { class: "limit-hints" }, el("p", { id: "p-limit" }), " ", el("p", { id: "p-accepted", "aria-label": "Accepted now" })),
      el("p", { class: "field-row" }, el("label", { for: "size", text: "Size" })),
      el("input", { id: "size", name: "size", type: "text", inputmode: "decimal", autocomplete: "off", "aria-describedby": "p-spend size-hint", on: { input: edited } }),
      el("div", { class: "quick", role: "group", "aria-label": "Share of your balance" },
        ...QUICK.map(([q, words]) => el("button", { type: "button", text: words, on: { click: () => quick(q) } }))),
      el("p", { id: "p-spend", "aria-label": "Available to spend" }),
      el("p", { id: "size-hint" }),
      choices("tif", "Time in force", [["GTC", "Good till cancelled"], ["IOC", "Next batch only"]], "seg"),
      el("p", { id: "tif-hint", hidden: "", text: IOC_HINT }),
      el("div", { class: "ticket-foot" },
        el("dl", { class: "summary" }, el("dt", { id: "amount-label" }), el("dd", { id: "amount" })),
        el("p", { id: "fee-rule", class: "hint" }),
        el("button", { type: "submit", id: "go", class: "go", text: "Buy BTC" }),
        el("p", { id: "order-outcome", class: "outcome", "aria-label": "Order outcome" }),
        el("p", { id: "pending-order", "aria-label": "Pending order" }),
        el("p", { id: "p-note", "aria-label": "Order note" }),
        el("p", { id: "p-check", "aria-label": "Pre-check" })),
      el("p", { class: "orders-line phone-only" }, el("span", { class: "orders-words" }, el("span", { id: "orders-summary", text: "No open orders" }), el("span", { class: "hint", id: "wait-line" })), el("a", { href: "#orders", text: "View" })));
    ticket.classList.add("ticket");
    const views = el("div", { class: "views" }, strip,
      el("div", { class: "col c1" },
        card("c-bal", "desk funds",
          head("c-bal", ["Balances"], el("span", { id: "faucet-slot" })),
          balances, el("p", { id: "balance-freshness", "aria-label": "Balance freshness" }),
          el("p", { class: "hint", id: "rank-line", "aria-label": "Leaderboard rank", hidden: "" })),
        ...(s.guest ? [card("c-guest", "trade",
          head("c-guest", ["Trade with test money"]),
          el("p", { id: "guest-first-order", text: "For your first order, use the reference price and enter a size in the order ticket." }),
          el("p", { id: "guest-first-fill", hidden: "" }, el("a", { href: "#account", text: "Keep this account and join the leaderboard" })))] : []),
        card("c-how", "desk",
          head("c-how", ["How this market works"]),
          el("p", { class: "how-line", text: `Everyone in a batch gets one price, a seal every ${seconds(s.sealMs)}.` }),
          el("details", { class: "how" }, el("summary", { text: "Learn more" }),
            el("p", { text: "Everyone in a batch gets one price; when resting orders fill, a buyer pays up to their limit, so treat your limit as the price you will pay." }),
            el("p", { text: "Arriving first in a batch earns no better price; speed still matters for getting in before the seal and for reacting to outside prices." })))),
      el("div", { class: "col c2" },
        card("c-ticket", "trade", el("h3", { id: "h-c-ticket", class: "vh", text: "Place an order" }), ticket)),
      el("div", { class: "col c3" },
        card("c-orders", "desk orders",
          head("c-orders", ["Open orders ", el("span", { class: "count", id: "orders-count" })],
            el("button", { type: "button", id: "cancel-all", text: "Cancel all…", on: { click: askCancelAll } })),
          el("div", { class: "confirm", id: "cancel-confirm", hidden: "" }, el("span", { id: "cancel-question" }),
            el("button", { type: "button", id: "cancel-yes", class: "danger", on: { click: () => once(confirmCancelAll) } }),
            el("button", { type: "button", id: "cancel-keep", text: "Keep", on: { click: keepOrders } })),
          el("p", { class: "hint", id: "wait-note" }),
          el("ul", { class: "list orders", id: "open-orders", "aria-label": "Open orders" }),
          el("p", { class: "empty", id: "orders-empty", text: "No open orders." })),
        card("c-recent", "desk",
          head("c-recent", ["Recent activity"], el("a", { href: "#history", id: "show-all", text: "Show all" })),
          el("ul", { class: "list", id: "recent", "aria-label": "Recent activity" }))),
      card("c-history", "history",
        head("c-history", ["History"], el("span", { class: "hint", id: "history-count" })),
        el("p", { class: "export" },
          el("button", { type: "button", id: "history-csv", disabled: "", "aria-describedby": "history-csv-hint", text: "Download CSV", on: { click: downloadHistory } }),
          " ", el("span", { class: "hint", id: "history-csv-hint", text: CSV_NOTHING })),
        el("div", { class: "filters" },
          el("p", {}, el("label", { for: "history-kind", text: "Show" }),
            el("select", { id: "history-kind", on: { change: renderHistory } }, ...HISTORY_KINDS.map(([value, text]) => el("option", { value, text })))),
          el("p", {}, el("label", { for: "history-search", text: "Search" }),
            el("input", { type: "search", id: "history-search", autocomplete: "off", spellcheck: "false", placeholder: "Order number, market or asset", "aria-describedby": "history-filter-note", on: { input: renderHistory } }))),
        el("p", { class: "hint", id: "history-filter-note", text: HISTORY_FILTER_NOTE }),
        el("p", { class: "hint", id: "history-shown", "aria-live": "polite" }),
        el("ul",{ class: "list", "aria-label": "History", id: "history-list" }),
        el("p", { class: "empty", id: "history-empty", hidden: "", text: HISTORY_NO_MATCH })),
      ...(s.guest ? [] : [fundsPart()]),
      card("c-keys", "account",
        head("c-keys", ["API keys"], el("a", { href: "/docs/", text: "API documentation" })),
        form(() => once(createKey),
          el("p", {}, el("label", { for: "scope", text: "Scope" }), " ", el("select", { id: "scope", name: "scope" }, el("option", { value: "read", text: "read" }), el("option", { value: "trade", text: "trade" }))),
          field("Address ranges (optional, comma-separated)", "ranges", "text", { autocomplete: "off" }),
          el("button", { type: "submit", text: "Create key" })),
        el("div", { id: "new-key" }),
        el("button", { type: "button", text: "Refresh keys", on: { click: () => once(() => readKeys(false)) } }),
        el("p", { id: "keys-suspended", hidden: "", text: "Suspended keys cannot access your account. Sign in with your password and authenticator code to re-enable each key you still use. If you revoked a key before the outage, revoke it again. Revoke keys you no longer use or do not recognise." }),
        el("p", { class: "empty", id: "keys-empty", text: "No API keys yet. A key lets a program read or trade for this account." }),
        el("table", { "aria-label": "API keys", id: "keys-table", hidden: "" }, el("thead", {}, el("tr", {}, ...["Key", "Permissions", "State", "Ranges", "Addresses", ""].map((h) => el("th", { text: h })))), el("tbody", { id: "keys" }))),
      card("c-feedback", "account",
        head("c-feedback", ["Feedback"]),
        el("p", { text: "Tell us what worked and what did not." }),
        el("p", {}, el("button", { type: "button", text: "Send feedback", on: { click: () => once(async () => showFeedback("account")) } }), " ",
          el("a", { class: "touch", href: TERMS_PATH, text: "About this test" }))),
      card("c-security", "account",
        head("c-security", ["Security"]),
        s.guest
          ? el("p", {}, el("button", { type: "button", text: s.guestAttached ? "Add authenticator" : "Add email", on: { click: () => once(keepGuest) } }))
          : el("p", {}, el("button", { type: "button", text: "Change password", on: { click: () => once(async () => showChangePassword()) } })),
        el("p", { class: "phone-only" }, el("button", { type: "button", text: s.guest ? "Close guest account" : "Sign out", on: { click: signOut } }))));
    trading = el("section", { class: "trading view-trade" }, el("h2", { class: "vh", text: "Trading" }), views);
    app.replaceChildren(trading);
    renderFaucet();
    chrome(true);
    barEnd.querySelector("button").textContent = s.guest ? "Close guest account" : "Sign out";
    applyView();
    renderTicket();
    renderLive();
    readRank();
  }

  let rankTimer = null;

  async function readRank() {
    const mine = s;
    if (rankTimer) clearTimeout(rankTimer);
    rankTimer = null;
    const line = document.getElementById("rank-line");
    if (!line || !mine.market || mine.market.faucet !== true) return;
    let r = null;
    try {
      r = await request("GET", "/v1/leaderboard/me");
    } catch (e) {
      r = null;
    }
    if (s !== mine || document.getElementById("rank-line") !== line) return;
    const d = r && r.status === 200 ? r.data : null;
    if (!d || typeof d.pnl !== "string") {
      line.hidden = true;
    } else {
      const sign = d.pnl.startsWith("-") ? "" : "+";
      const place = d.reason === "guest" ? "Guest accounts are unranked"
        : Number.isInteger(d.rank) ? `Leaderboard rank ${d.rank}` : "Not ranked yet";
      line.replaceChildren(`${place}, profit and loss ${sign}${d.pnl.replace(/(\.\d\d)\d*$/, "$1")} USDT. `, el("a", { class: "touch", href: "/leaderboard/", text: "Leaderboard" }));
      line.hidden = false;
    }
    rankTimer = setTimeout(readRank, 60000);
  }

  function noAssetBalance(b, asset) {
    const keys = ASSET_BALANCE[asset];
    if (!keys) return false;
    if (!b) return true;
    return keys.every((k) => typeof b[k] === "string" && /^0(?:\.0+)?$/.test(b[k]));
  }

  function heldDeposits(f) {
    if (!f || !f.first) return [];
    const seen = new Set();
    const out = [];
    for (const d of f.first.listed) {
      if (!d || d.state !== "suspense") continue;
      const key = `${String(d.network)}:${String(d.asset)}:${String(d.txid)}:${String(d.k)}`;
      if (seen.has(key)) continue;
      seen.add(key);
      out.push(d);
    }
    return out;
  }

  function renderStart(open) {
    const old = document.getElementById("c-start");
    const b = s.balance;
    if (!open || !b || !Object.keys(ASSET_BALANCE).every((asset) => noAssetBalance(b, asset))) {
      if (old) old.remove();
      return;
    }
    const strip = document.querySelector(".views .strip");
    if (old || !strip) return;
    const start = card("c-start", "trade", el("h3", { id: "h-c-start", text: "Start with test money" }),
      el("p", { id: "start-balance", "aria-label": "Your balance", text: `Your balance: ${amounts.usdt(b.usdt_available)} USDT, ${amounts.btc(b.btc_available)} BTC` }),
      el("button", { type: "button", id: "start-claim", class: "action", text: "Get test money", on: { click: () => once(faucet) } }),
      ...(certification() ? [el("p", { class: "hint", id: "start-note", text: OPERATOR_NOTE })] : []));
    start.id = "c-start";
    start.classList.add("phone-only");
    strip.after(start);
  }

  function renderFaucet() {
    const slot = document.getElementById("faucet-slot");
    if (!slot) return;
    const held = heldDeposits(s.funds);
    const hide = held.some((d) => noAssetBalance(s.balance, d.asset));
    const show = Boolean(s.market && s.market.faucet === true) && !hide && !s.guest;
    renderStart(show);
    if (!show) {
      slot.replaceChildren();
      return;
    }
    if (!slot.querySelector("button")) slot.replaceChildren(el("button", { type: "button", text: "Claim faucet", on: { click: () => once(faucet) } }));
  }

  function chrome(on) {
    for (const node of [topnav, tabs, live, barEnd]) node.hidden = !on;
  }

  function forgetView() {
    if (location.hash) history.replaceState(null, "", location.pathname + location.search);
  }

  function viewName() {
    const v = location.hash.slice(1);
    if (s.guest && v === "funds") return "trade";
    return VIEWS.includes(v) ? v : "trade";
  }

  function errorView() {
    if (trading) return viewName();
    if (app.firstElementChild?.classList.contains("front")) return "sign-in";
    const h = app.querySelector("h2");
    if (h?.dataset.view) return h.dataset.view;
    const slug = String((h && h.textContent) || "page").toLowerCase().replace(/[^a-z]+/g, "-").replace(/^-+|-+$/g, "").slice(0, 20);
    return slug || "page";
  }
  window.fbxCurrentView = errorView;

  function applyView() {
    if (!trading) return forgetView();
    const v = viewName();
    if (location.hash && v === "trade") forgetView();
    trading.className = `trading view-${v}`;
    for (const a of [topnav, tabs].flatMap((nav) => [...nav.querySelectorAll('[data-view="funds"]')])) {
      a.hidden = s.guest;
    }
    for (const a of topnav.querySelectorAll("a")) {
      if (a.dataset.view === v || (v === "orders" && a.dataset.view === "trade")) a.setAttribute("aria-current", "page");
      else a.removeAttribute("aria-current");
    }
    const site = v === "history" ? "history" : v === "trade" || v === "orders" ? "trade" : "";
    for (const a of document.querySelectorAll("[data-site]")) {
      if (a.dataset.site === site) a.setAttribute("aria-current", "page");
      else a.removeAttribute("aria-current");
    }
    for (const a of tabs.querySelectorAll("a")) {
      if (a.dataset.view === v) a.setAttribute("aria-current", "page");
      else a.removeAttribute("aria-current");
    }
    if (v !== shownView) {
      window.scrollTo(0, 0);
      if (shownView && !s.pending.size) say("");
    }
    shownView = v;
  }

  function icon(view) {
    const svg = document.createElementNS(SVG, "svg");
    svg.setAttribute("viewBox", "0 0 24 24");
    svg.setAttribute("fill", "none");
    svg.setAttribute("aria-hidden", "true");
    for (const d of ICONS[view]) {
      const path = document.createElementNS(SVG, "path");
      path.setAttribute("d", d);
      svg.append(path);
    }
    return svg;
  }

  function buildChrome() {
    for (const [view, words] of NAV) {
      if (view !== "orders") topnav.append(el("a", { href: `#${view}`, "data-view": view, text: words }));
      tabs.append(el("a", { href: `#${view}`, "data-view": view }, icon(view), words));
    }
    barEnd.append(el("button", { type: "button", text: "Sign out", on: { click: signOut } }));
    window.addEventListener("hashchange", applyView);
    for (const a of document.querySelectorAll("a[data-to]")) a.href = a.dataset.to;
    const news = document.getElementById("whatsnew");
    const latest = Array.isArray(window.fbxNews) ? window.fbxNews[0] : null;
    if (news && latest && typeof latest.text === "string") {
      news.textContent = latest.text;
      news.hidden = false;
    }
    document.addEventListener("click", (e) => {
      const link = e.target.closest("[data-site]");
      if (!link || e.defaultPrevented || e.button || e.metaKey || e.ctrlKey || e.shiftKey) return;
      if (link.dataset.site === "trade" && trading) {
        e.preventDefault();
        location.hash = "#trade";
      }
    });
  }

  const sideOf = () => {
    const c = document.querySelector('input[name="side"]:checked');
    return c ? c.value : "buy";
  };

  const tifOf = () => {
    const c = document.querySelector('input[name="tif"]:checked');
    return c ? c.value : "GTC";
  };

  function refTicks() {
    const m = s.market;
    return m && m.reference && typeof m.reference.price === "string" ? exact(m.reference.price, 2) : null;
  }

  const windowMs = () => 3 * Math.max(1000, s.sealMs);

  function liveState() {
    if (s.outage) return "outage";
    if (s.leaving) return "stale";
    if (!s.marketMono || performance.now() - s.marketMono >= windowMs()) return "stale";
    return refTicks() === null ? "noref" : "live";
  }

  function renderLive() {
    if (!trading) return;
    const mine = s;
    const state = liveState();
    live.dataset.state = state;
    const when = state === "outage" || !mine.marketAt ? [] : [el("span", { class: "live-time", text: `${state === "live" ? "updated" : "last read"} ${utcAt(mine.marketAt)} UTC` })];
    live.replaceChildren(el("span", { text: LIVE_WORDS[state] }), ...when);
    const use = document.getElementById("use-ref");
    if (use) {
      use.disabled = state !== "live";
      use.textContent = state === "live" ? `Use reference ${price(refTicks())} as my limit` : state === "noref" ? "No reference to use" : "Reference not current";
    }
    if (mine.liveTimer) clearTimeout(mine.liveTimer);
    mine.liveTimer = null;
    if (state === "live" || state === "noref") {
      const left = windowMs() - (performance.now() - mine.marketMono);
      mine.liveTimer = setTimeout(() => {
        if (s === mine) renderLive();
      }, Math.max(0, left) + 1);
    }
  }

  function useReference() {
    const t = refTicks();
    if (liveState() !== "live" || t === null) return renderLive();
    document.getElementById("price").value = price(t);
    edited();
  }

  function typedLots() {
    const node = document.getElementById("size");
    const lots = node ? amounts.lots(node.value) : null;
    return lots === null ? null : BigInt(lots);
  }

  function renderTicket() {
    const go = document.getElementById("go");
    if (!go || !s.market) return;
    const side = sideOf();
    const base = String(s.market.market).split(/[-/]/)[0] || "BTC";
    go.textContent = `${side === "sell" ? "Sell" : "Buy"} ${base}`;
    go.className = side === "sell" ? "go sell" : "go";
    setText("p-limit", side === "sell" ? "Your price is a limit: a sell can get down to it, never lower." : "Your price is a limit: a buy can pay up to it, never more.");
    const t = typedTicks();
    const l = typedLots();
    setText("amount-label", side === "sell" ? "Receive if filled, before fees" : "Pay if filled, before fees");
    setText("amount", t !== null && l !== null ? `${side === "sell" ? "at least" : "at most"} ${amounts.usdt(t * l)} USDT` : "—");
    const fee = point(String(s.market.taker_fee_micros), 6);
    setText("fee-rule", `Fee ${fee} USDT, once, only if it fills in the batch it joins; fills in later batches are free.${side === "sell" ? " A sell's fee is never more than it receives." : ""}`);
    const hint = document.getElementById("tif-hint");
    if (hint) hint.hidden = tifOf() !== "IOC";
  }

  function usablePrice(ticks) {
    if (ticks === null || outside(ticks)) return false;
    const b = band();
    return !(b && ticks > b.buyMax);
  }

  function quick(q) {
    const side = sideOf();
    setText("size-hint", "");
    const b = s.balance;
    const m = s.market;
    if (!b || !m) return setText("size-hint", "Your balance is not read yet; type a size.");
    const held = exact(side === "sell" ? b.btc_available : b.usdt_available, 0);
    const fee = exact(String(m.taker_fee_micros), 0);
    const most = exact(String(m.max_lots), 0);
    if (held === null || fee === null || most === null) return setText("size-hint", "Your balance is not read yet; type a size.");
    const ticks = typedTicks();
    let lots;
    if (side === "sell") {
      lots = held * q / 100n / 10000n;
    } else {
      if (!usablePrice(ticks)) return setText("size-hint", "Type a price to see the most you can buy.");
      const budget = held > fee ? held - fee : 0n;
      lots = budget * q / 100n / ticks;
    }
    let cap = most;
    const { cost } = limitsOf();
    if (cost !== null && ticks !== null && ticks > 0n && cost / ticks < cap) cap = cost / ticks;
    if (lots > cap) lots = cap;
    const input = document.getElementById("size");
    if (lots === 0n) {
      input.value = "";
      edited();
      return setText("size-hint", side === "sell" ? "Not enough BTC for 0.0001 BTC." : "Not enough USDT for 0.0001 BTC at this price.");
    }
    input.value = lotsText(lots);
    edited();
    if (!recent(s.heldAt)) setText("size-hint", "Worked out by your last balance read, which is not current.");
  }

  function askWords() {
    const n = s.openCount;
    setText("cancel-question", n > 0 ? `Cancel all ${n} open order${n === 1 ? "" : "s"}?` : "No open orders are shown. Cancel any the exchange holds?");
    setText("cancel-yes", n > 0 ? `Yes, cancel ${n}` : "Yes, cancel them");
  }

  function askCancelAll() {
    askWords();
    document.getElementById("cancel-confirm").hidden = false;
    document.getElementById("cancel-all").hidden = true;
    document.getElementById("cancel-keep").focus();
  }

  function keepOrders() {
    const box = document.getElementById("cancel-confirm");
    if (!box) return;
    box.hidden = true;
    const all = document.getElementById("cancel-all");
    all.hidden = false;
    all.focus();
  }

  async function confirmCancelAll() {
    await cancelAll();
    const box = document.getElementById("cancel-confirm");
    if (!box || box.hidden) return;
    const had = box.contains(document.activeElement);
    box.hidden = true;
    const all = document.getElementById("cancel-all");
    all.hidden = false;
    if (had) all.focus();
  }

  function orderSay(text) {
    say(text);
    setText("order-outcome", text);
  }

  function orderSayWith(text, label, fn) {
    sayWith(text, label, fn);
    setText("order-outcome", text);
  }

  function showChangePassword() {
    stop();
    say("");
    screen("Change password",
      form(() => once(changePassword),
        field("New password", "new-password", "password", { autocomplete: "new-password", required: "" }),
        field("Repeat the new password", "new-password-again", "password", { autocomplete: "new-password", required: "" }),
        alertBox(), el("button", { type: "submit", text: "Change password" })),
      el("button", { type: "button", text: "Back to trading", on: { click: () => once(enterTrading) } }));
  }

  function refreshRequired(r) {
    const error = r.data && r.data.error;
    return r.status === 403 && Boolean(error) && error.id === "session_refresh_required";
  }

  function clearPasswords() {
    for (const id of ["new-password", "new-password-again"]) {
      const input = document.getElementById(id);
      if (input) input.value = "";
    }
  }

  async function enterAfterChange() {
    await enterTrading();
    if (s.outage && s.outage.resume === enterTrading) s.outage.resume = enterAfterChange;
    const failed = statusLine.textContent || (s.outage ? RESTARTING : "");
    say(failed ? PASSWORD_CHANGED_BUT + failed : PASSWORD_CHANGED);
  }

  async function changePassword() {
    showAlert([]);
    say("");
    const password = value("new-password");
    if (password !== value("new-password-again")) return showAlert([PASSWORDS_DIFFER]);
    try {
      const flow = await kratos("GET", "/self-service/settings/browser");
      if (flow.status === 401) return sessionEnded();
      if (flow.status === 403 && flow.data && flow.data.code === "aal" && uuid(flow.data.flow)) return showTotpLogin(flow.data.flow);
      if (refreshRequired(flow)) return leave(PASSWORD_REFRESH);
      if (flow.status === 429) return showAlert([errorText(flow)]);
      if (flow.status !== 200 || !uuid(flow.data && flow.data.id)) return unreachable();
      let r;
      try {
        r = await kratos("POST", `/self-service/settings?flow=${flow.data.id}`,
          { method: "password", password, csrf_token: csrfOf(flow.data) });
      } catch (e) {
        clearPasswords();
        return showAlert([PASSWORD_UNKNOWN]);
      }
      if (r.status === 200 && r.data && r.data.state === "success") {
        clearPasswords();
        return enterAfterChange();
      }
      if (r.status === 400 && r.data && r.data.ui) return showAlert(messages(r.data));
      if (r.status === 401) return sessionEnded();
      if (refreshRequired(r)) return leave(PASSWORD_REFRESH);
      if (r.status === 403 && r.data && r.data.code === "aal" && uuid(r.data.flow)) return showTotpLogin(r.data.flow);
      if (r.status === 429) return showAlert([errorText(r)]);
      if (r.status === 410) return unreachable();
      clearPasswords();
      showAlert([PASSWORD_UNKNOWN]);
    } catch (e) {
      unreachable();
    }
  }

  async function refresh(started) {
    if (s.polling || !s.cursor || s.outage) return;
    const mine = s;
    mine.polling = true;
    try {
      for (let round = 0; round < 2; round += 1) {
        let b;
        try {
          b = await request("GET", "/v1/balance");
        } catch (e) {
          staleBalance(mine);
          throw e;
        }
        if (s !== mine) return;
        if (!handleRead(b)) {
          staleBalance(mine);
          return;
        }
        mine.balanceAt = Date.now();
        mine.balanceGood = utcNow();
        setText("balance-freshness", "");
        armBalance(mine);
        for (const id of ["usdt_available", "usdt_reserved", "fee_reserved"]) setText(`b-${id}`, amounts.usdt(b.data[id]));
        for (const id of ["btc_available", "btc_reserved"]) setText(`b-${id}`, amounts.btc(b.data[id]));
        setText("b-btc_held", typeof b.data.btc_held === "string" ? fixed(b.data.btc_held, 8) : "?");
        mine.balance = b.data;
        mine.heldAt = Date.now();
        renderFaucet();
        if (started && round === 0) renderPrices();
        else await readMarket();
        if (s !== mine) return;
        const o = await request("GET", "/v1/orders/open");
        if (s !== mine || !handleRead(o)) return;
        renderOrders(o.data.orders || []);
        const h = await readHistory(mine);
        if (s !== mine) return;
        if (h === "again") continue;
        if (h !== "done") return;
        resolvePending();
        connection.textContent = "";
        s.backoff = 0;
        s.interval = Math.max(1000, Number(s.market.seal_interval_ms) || 1000);
        return;
      }
    } catch (e) {
      if (s === mine && e !== SUPERSEDED) outage(null);
    } finally {
      mine.polling = false;
    }
  }

  function staleBalance(mine) {
    if (s !== mine) return;
    mine.balance = null;
    renderPrices();
    renderFaucet();
    setText("balance-freshness", mine.balanceGood ? `Balances last updated ${mine.balanceGood} UTC; not current.` : "Balances are not current.");
  }

  function armBalance(mine) {
    if (mine.balanceTimer) clearTimeout(mine.balanceTimer);
    mine.balanceTimer = setTimeout(() => staleBalance(mine), FUNDS_STALE_MS);
  }

  function fundsPart() {
    if (!mainnet() && !certification()) {
      return el("section", { class: "card c-funds", "aria-label": "Funds", id: "funds-card", "data-views": "funds" },
        el("h3", { text: "Funds" }), el("p", { text: MODE_UNKNOWN }));
    }
    return el("section", { class: "card c-funds", "aria-label": "Funds", id: "funds-card", "data-views": "funds" },
      el("h3", { text: "Funds" }),
      el("div", { id: "funds-rails" }),
      el("div", { id: "funds-blocks", hidden: "" },
        el("p", { id: "rail-state", hidden: "" }),
        el("section", { "aria-label": "Deposit", id: "deposit-block" },
          el("h4", { text: `Deposit BTC on ${fundsName()}` }),
          el("p", { text: mainnet() ? REAL_DEPOSIT : TESTNET_WARNING }),
          el("p", { id: "deposit-limits", "aria-label": "Deposit limits" }),
          el("div", { id: "deposit-address" })),
        el("section", { "aria-label": "Withdraw", id: "withdraw-block" },
          el("h4", { text: `Withdraw BTC on ${fundsName()}` }),
          el("p", { text: mainnet() ? REAL_OWNERS : "Testnet coins only. Testnet coins have no value." }),
          el("div", { id: "withdraw" }),
          el("p", { id: "funds-limits", "aria-label": "Withdrawal limits" }))),
      el("section", { "aria-label": "Held transfers", id: "held-block", hidden: "" },
        el("h4", { text: "Held deposits" }),
        el("ul", { id: "held-deposits", "aria-label": "Held by the exchange", class: "list" }),
        el("p", { id: "held-older-note", hidden: "", text: "Older deposits are not checked here; see History." })),
      el("section", { "aria-label": "Funds history" },
        el("h4", { text: "Funds history" }),
        el("p", { id: "pending-more" }),
        el("ul", { id: "deposits", "aria-label": "Deposits", ...(mainnet() ? { class: "list" } : {}) }),
        el("button", { type: "button", id: "deposits-older", text: "Show older", hidden: "", on: { click: showOlder } }),
        el("p", { id: "w-cancel" }),
        el("ul", { id: "withdrawals", "aria-label": "Withdrawals", ...(mainnet() ? { class: "list" } : {}) }),
        el("button", { type: "button", id: "withdrawals-older", text: "Show older", hidden: "", on: { click: showOlderWithdrawals } })),
      el("p", { id: "funds-freshness", "aria-label": "Funds freshness" }),
      el("p", { id: "funds-stale" }));
  }

  function startFunds() {
    stopFunds();
    if (s.leaving || (!mainnet() && !certification())) return;
    const f = { rails: null, railsAt: "", railsStale: false, address: null, shown: null, pendingSince: null, first: null, firstKey: "",
      older: [], next: null, goodAt: "", interval: FUNDS_POLL_MS, polling: false, olderBusy: false, timer: null, staleTimer: null,
      w: null, wFirst: null, wKey: "", wOlder: [], wNext: null, wOlderBusy: false, resolving: false };
    s.funds = f;
    f.w = lockable() ? intentView("") : { view: "nolocks" };
    renderWithdraw(f);
    armStale(f);
    pollFunds();
  }

  function stopFunds() {
    const f = s.funds;
    if (!f) return;
    if (f.timer) clearTimeout(f.timer);
    if (f.staleTimer) clearTimeout(f.staleTimer);
    f.timer = null;
    f.staleTimer = null;
    s.funds = null;
  }

  function armStale(f) {
    if (f.staleTimer) clearTimeout(f.staleTimer);
    f.staleTimer = setTimeout(() => {
      if (s.funds !== f) return;
      setText("funds-stale", "Funds are not current.");
      f.railsStale = true;
      if (f.rails) {
        const rail = supportedRail(f.rails);
        renderLimits(f, rail);
        renderDepositLimits(f, rail);
      }
    }, FUNDS_STALE_MS);
  }

  async function pollFunds() {
    const mine = s;
    const f = mine.funds;
    if (!f || f.polling) return;
    if (mine.outage && mine.outage.seen !== null && mine.outage.seen !== "serving") {
      f.timer = setTimeout(pollFunds, f.interval);
      return;
    }
    f.polling = true;
    let good = false;
    try {
      good = await readFunds(mine, f);
    } catch (e) {
      good = false;
    } finally {
      f.polling = false;
    }
    if (s !== mine || s.funds !== f) return;
    if (good) {
      f.goodAt = utcNow();
      f.interval = FUNDS_POLL_MS;
      setText("funds-freshness", "");
      setText("funds-stale", "");
      armStale(f);
    } else {
      f.interval = Math.min(FUNDS_BACKOFF_MS, f.interval * 2);
      if (f.goodAt) setText("funds-freshness", `Funds last updated ${f.goodAt} UTC; retrying.`);
    }
    f.timer = setTimeout(pollFunds, f.interval);
  }

  function fundsRead(r) {
    if (r.status === 200 && r.data && typeof r.data === "object") return true;
    if (r.status === 401) sessionEnded();
    else if (r.status === 403 && r.data && r.data.code === "aal") stepUp();
    return false;
  }

  const supportedRail = (rails) => (rails || []).find((r) => r && r.asset === FUNDS_ASSET && r.network === fundsNetwork()) || null;

  async function readFunds(mine, f) {
    let r;
    try {
      r = await request("GET", "/v1/rails");
    } catch (e) {
      if (s === mine && s.funds === f) {
        f.railsStale = true;
        renderRails(f);
      }
      return false;
    }
    if (s !== mine || s.funds !== f) return false;
    if (!fundsRead(r) || !Array.isArray(r.data.rails)) {
      f.railsStale = true;
      renderRails(f);
      return false;
    }
    f.rails = r.data.rails;
    f.railsAt = utcNow();
    f.railsStale = false;
    renderRails(f);
    const addressRead = supportedRail(f.rails) && (!f.address || f.address.state !== "ready")
      ? request("GET", `/v1/deposit-address?asset=${FUNDS_ASSET}&network=${fundsNetwork()}`).catch(() => null) : null;
    const d = await request("GET", `/v1/deposits?limit=${FUNDS_PAGE}`);
    if (s !== mine || s.funds !== f || !fundsRead(d)) return false;
    if (d.data.account !== mine.account) {
      sessionEnded();
      return false;
    }
    acceptDeposits(f, d.data);
    const w = await request("GET", `/v1/withdrawals?limit=${FUNDS_PAGE}`);
    if (s !== mine || s.funds !== f || !fundsRead(w) || !Array.isArray(w.data.withdrawals)) return false;
    if (w.data.account !== mine.account) {
      sessionEnded();
      return false;
    }
    acceptWithdrawals(f, w.data);
    if (addressRead) {
      const a = await addressRead;
      if (s !== mine || s.funds !== f) return false;
      if (a && a.status === 400 && a.data && a.data.code === "rail") {
        f.address = { state: "closed" };
      } else if (a && fundsRead(a)) {
        if (a.data.account !== mine.account) {
          sessionEnded();
          return false;
        }
        f.address = a.data;
      }
      renderAddress(f);
    }
    syncWithdraw(f);
    resolveFromHistory(mine, f);
    return true;
  }

  function renderRails(f) {
    const box = document.getElementById("funds-rails");
    const blocks = document.getElementById("funds-blocks");
    if (!box || !blocks) return;
    if (f.rails === null) {
      box.replaceChildren(el("p", { text: "Deposits and withdrawals could not be loaded; they will be tried again." }));
      return;
    }
    const rail = supportedRail(f.rails);
    const lines = mainnet() ? realRailLines(f.rails, rail) : f.rails.filter((r) => r !== rail)
      .map((r) => el("p", { text: `${String(r && r.asset)} on ${String(r && r.network)} is not supported on this page.` }));
    if (!rail) lines.unshift(el("p", { text: "Deposits and withdrawals are not open on this exchange." }));
    box.replaceChildren(...lines);
    blocks.hidden = !rail;
    if (mainnet()) {
      const state = document.getElementById("rail-state");
      const stateWords = rail && STATE_WORDS[rail.state];
      if (state) {
        state.textContent = stateWords ? stateWords(fundsName()) : "";
        state.hidden = !stateWords;
      }
      const deposit = document.getElementById("deposit-block");
      if (deposit) deposit.hidden = Boolean(stateWords);
      const withdrawing = document.getElementById("withdraw-block");
      if (withdrawing) withdrawing.hidden = Boolean(rail && rail.state === "paused");
    }
    renderLimits(f, rail);
    renderDepositLimits(f, rail);
  }

  function realRailLines(rails, rail) {
    const lines = [];
    for (const key of MAINNET_RAILS) {
      const [asset, network] = key.split("/");
      const found = (rails || []).find((r) => r && r.asset === asset && r.network === network);
      if (found === rail) continue;
      const name = RAIL_NAMES[key];
      if (!found) lines.push(el("p", { text: `${name} is not open on this exchange.` }));
      else if (STATE_WORDS[found.state]) lines.push(el("p", { text: STATE_WORDS[found.state](name) }));
      else lines.push(el("p", { text: `${name} is not open on this page yet.` }));
    }
    return lines;
  }

  function renderLimits(f, rail) {
    const line = document.getElementById("funds-limits");
    if (!line || !rail) return;
    if (mainnet()) {
      const left = rail.account_day_left;
      const all = rail.exchange_day_left;
      const mine = left === null || left === undefined || typeof rail.day !== "string" ? "" : ` On ${rail.day} (UTC) you can withdraw up to ${fixed(String(left), 8)} BTC more`;
      const whole = all === null || all === undefined ? "." : `; the exchange as a whole up to ${fixed(String(all), 8)} BTC more.`;
      line.textContent = `At least ${fixed(String(rail.minimum), 8)} BTC.${mine}${mine ? whole : ""} As of ${f.railsAt} UTC. ${REAL_FEE}${f.railsStale ? " (not current)" : ""}`;
      return;
    }
    const day = rail.account_day_limit;
    const limit = day === null || day === undefined
      ? `You have no BTC day limit, as of ${f.railsAt} UTC.`
      : `Your BTC limit is ${String(day)} a day (UTC), over all BTC routes, as of ${f.railsAt} UTC. Cancelled withdrawals still count toward it.`;
    line.textContent = `At least ${String(rail.minimum)} BTC. ${limit} The exchange's own daily limit can refuse sooner. No exchange fee; the exchange pays the network fee.${f.railsStale ? " (not current)" : ""}`;
  }

  function renderDepositLimits(f, rail) {
    const line = document.getElementById("deposit-limits");
    if (!line || !rail) return;
    const min = mainnet() ? fixed(String(rail.minimum), 8) : String(rail.minimum);
    line.textContent = `At least ${min} BTC per deposit. ${DEPOSIT_LIMIT_HELD} As of ${f.railsAt} UTC.${f.railsStale ? " (not current)" : ""}`;
  }

  function renderAddress(f) {
    const box = document.getElementById("deposit-address");
    if (!box) return;
    const a = f.address || {};
    if (a.state === "ready" && typeof a.address === "string") {
      if (f.shown === a.address) return;
      f.shown = a.address;
      const address = a.address;
      box.replaceChildren(
        el("p", { text: "Your deposit address" }),
        el("p", {}, el("code", { "aria-label": "Your deposit address", text: address })),
        el("p", {}, el("button", { type: "button", text: "Copy address", on: { click: (e) => copyAddress(e.currentTarget, address) } })),
        el("p", { id: "copy-result" }),
        qrCode(address, "QR code of your deposit address", "The QR code could not be drawn; copy the address instead."),
        el("p", { text: mainnet() ? "Credited after 6 confirmations." : "Credited after the network confirms it. The time varies; it can take an hour or more." }));
      return;
    }
    f.shown = null;
    if (a.state === "closed") {
      f.pendingSince = null;
      box.replaceChildren(el("p", { text: "This deposit route is closed." }));
      return;
    }
    if (f.pendingSince === null) f.pendingSince = Date.now();
    const lines = [el("p", { text: "Your deposit address is being made." })];
    if (Date.now() - f.pendingSince >= ADDRESS_WAIT_MS) {
      lines.push(el("p", { text: "Your deposit address is not ready yet. The deposit service may be stopped; tell the operator." }));
    }
    box.replaceChildren(...lines);
  }

  async function copyAddress(button, address) {
    try {
      await navigator.clipboard.writeText(address);
    } catch (e) {
      setText("copy-result", "Copy failed; select the address and copy it.");
      return;
    }
    setText("copy-result", "");
    button.textContent = "Copied";
    setTimeout(() => {
      button.textContent = "Copy address";
    }, COPIED_MS);
  }

  function rect(x, y, size, fill) {
    const node = document.createElementNS(SVG, "rect");
    for (const [k, v] of [["x", x], ["y", y], ["width", size], ["height", size], ["fill", fill]]) node.setAttribute(k, String(v));
    return node;
  }

  function qrCode(text, label, missing) {
    if (typeof qrcode !== "function") return el("p", { text: missing });
    const q = qrcode(0, "M");
    q.addData(text, "Byte");
    q.make();
    const n = q.getModuleCount();
    const size = (n + 2 * QR_MARGIN) * QR_CELL;
    const svg = document.createElementNS(SVG, "svg");
    for (const [k, v] of [["width", size], ["height", size], ["viewBox", `0 0 ${size} ${size}`], ["role", "img"], ["aria-label", label]]) {
      svg.setAttribute(k, String(v));
    }
    svg.append(rect(0, 0, size, "#ffffff"));
    for (let row = 0; row < n; row += 1) {
      for (let col = 0; col < n; col += 1) {
        if (q.isDark(row, col)) svg.append(rect((col + QR_MARGIN) * QR_CELL, (row + QR_MARGIN) * QR_CELL, QR_CELL, "#000000"));
      }
    }
    return svg;
  }

  function acceptDeposits(f, data) {
    const pending = Array.isArray(data.pending) ? data.pending : [];
    const listed = Array.isArray(data.deposits) ? data.deposits : [];
    const next = typeof data.next === "string" ? data.next : null;
    const more = data.pending_more === true;
    const key = JSON.stringify([pending, listed, next, more]);
    if (key === f.firstKey) return;
    f.firstKey = key;
    f.first = { pending, listed, more };
    f.older = [];
    f.next = next;
    renderDeposits(f);
  }

  function shortId(full, label) {
    const text = String(full);
    if (text.length <= 20) return el("code", { "data-cell": label, text });
    const copied = el("button", { type: "button", text: "Copy", on: { click: (e) => copyText(e.currentTarget, text) } });
    return el("details", { class: "short-id", "data-cell": label },
      el("summary", { text: `${text.slice(0, 8)}…${text.slice(-8)}` }), el("code", { text }), " ", copied);
  }

  async function copyText(button, text, label = "Copy") {
    try {
      await navigator.clipboard.writeText(text);
      button.textContent = "Copied";
    } catch (e) {
      button.textContent = "Copy failed; select it";
    }
    setTimeout(() => {
      button.textContent = label;
    }, COPIED_MS);
  }

  function fundsRow(kind, amountText, asset, status, when, id, more) {
    return el("li", { class: "funds-row" },
      el("span", { "data-cell": "kind", text: kind }),
      el("span", { "data-cell": "amount", text: `${fixed(String(amountText), scaleOf(asset))} ${String(asset)}` }),
      el("span", { "data-cell": "status", text: status }),
      el("span", { "data-cell": "when", text: when }),
      id === null ? el("span", { "data-cell": "id", text: "No transaction yet" }) : shortId(id, "id"), ...(more || []));
  }

  function depositRow(d, pending) {
    const n = d.confirmations;
    const block = d.block && d.block.height !== undefined ? `block ${String(d.block.height)}` : "pending";
    let status;
    if (pending) status = `Pending, ${n === 1 ? "1 confirmation" : `${String(n)} confirmations`}; not spendable yet`;
    else if (d.state === "credited") status = "Credited";
    else if (d.state === "suspense" && d.reason === "unknown_origin") status = UNKNOWN_STATUS;
    else if (d.state === "suspense") status = `Received, not credited (${wordFor(SUSPENSE, d.reason)}); the operators review it. ${SUSPENSE_HELD}`;
    else if (d.state === "removed") status = "Removed: the block was replaced; it may come back as pending";
    else status = "Recorded";
    return fundsRow("Deposit", d.amount, d.asset, status, pending ? "pending" : block, d.txid);
  }

  function depositLine(d, pending) {
    if (mainnet()) return depositRow(d, pending);
    const amount = `${String(d.amount)} ${String(d.asset)}`;
    let words;
    if (pending) {
      const n = d.confirmations;
      words = `Pending: ${amount}, ${n === 1 ? "1 confirmation" : `${String(n)} confirmations`}. Not spendable yet.`;
    } else if (d.state === "credited") {
      words = `Credited: ${amount}, in block ${String(d.block && d.block.height)}.`;
    } else if (d.state === "suspense") {
      words = mainnet() && d.reason === "unknown_origin"
        ? `Received, not credited: ${amount}; ${UNKNOWN_SENDER}`
        : `Needs operator review: ${amount}, not credited (${wordFor(SUSPENSE, d.reason)}). ${SUSPENSE_HELD}`;
    } else if (d.state === "removed") {
      words = `Removed: ${amount}. The block was replaced; it may come back as pending.`;
    } else {
      words = `${String(d.state)}: ${amount}.`;
    }
    return el("li", {}, el("span", { text: words }), " ", el("span", { text: `Transaction ${String(d.txid)}` }));
  }

  function renderHeld(f) {
    const block = document.getElementById("held-block");
    const list = document.getElementById("held-deposits");
    if (!block || !list) return;
    const held = heldDeposits(f);
    block.hidden = held.length === 0;
    list.replaceChildren(...held.map((d) => depositLine(d, false)));
    const note = document.getElementById("held-older-note");
    if (note) note.hidden = f.next === null && f.older.length === 0;
  }

  function renderDeposits(f) {
    renderHeld(f);
    const list = document.getElementById("deposits");
    if (!list || !f.first) return;
    list.replaceChildren(...f.first.pending.map((d) => depositLine(d, true)),
      ...[...f.first.listed, ...f.older].map((d) => depositLine(d, false)));
    setText("pending-more", f.first.more ? "More pending deposits than shown." : "");
    const older = document.getElementById("deposits-older");
    if (older) older.hidden = f.next === null;
    renderFaucet();
  }

  async function showOlder() {
    const mine = s;
    const f = mine.funds;
    if (!f || f.next === null || f.olderBusy) return;
    const before = f.next;
    const key = f.firstKey;
    f.olderBusy = true;
    let r;
    try {
      r = await request("GET", `/v1/deposits?limit=${FUNDS_PAGE}&before=${encodeURIComponent(before)}`);
    } catch (e) {
      return;
    } finally {
      f.olderBusy = false;
    }
    if (s !== mine || s.funds !== f || f.firstKey !== key || f.next !== before || !fundsRead(r)) return;
    if (r.data.account !== mine.account) return sessionEnded();
    f.older.push(...(Array.isArray(r.data.deposits) ? r.data.deposits : []));
    f.next = typeof r.data.next === "string" ? r.data.next : null;
    renderDeposits(f);
  }

  function polymod(values) {
    const generator = [0x3b6a57b2, 0x26508e6d, 0x1ea119fa, 0x3d4233dd, 0x2a1462b3];
    let chk = 1;
    for (const v of values) {
      const top = chk >>> 25;
      chk = (((chk & 0x1ffffff) << 5) ^ v) >>> 0;
      for (let i = 0; i < 5; i += 1) {
        if ((top >>> i) & 1) chk = (chk ^ generator[i]) >>> 0;
      }
    }
    return chk;
  }

  function eightBits(data) {
    let acc = 0;
    let n = 0;
    const out = [];
    for (const v of data) {
      acc = ((acc << 5) | v) & 0xfff;
      n += 5;
      while (n >= 8) {
        n -= 8;
        out.push((acc >> n) & 0xff);
      }
    }
    if (n >= 5 || ((acc << (8 - n)) & 0xff)) return null;
    return out;
  }

  function segwit(hrp, text) {
    if ([...text].some((c) => c.charCodeAt(0) < 33 || c.charCodeAt(0) > 126)) return false;
    if (text.toLowerCase() !== text && text.toUpperCase() !== text) return false;
    const bech = text.toLowerCase();
    const pos = bech.lastIndexOf("1");
    if (pos < 1 || pos + 7 > bech.length || bech.length > 90 || bech.slice(0, pos) !== hrp) return false;
    const data = [];
    for (const c of bech.slice(pos + 1)) {
      const d = BECH32.indexOf(c);
      if (d < 0) return false;
      data.push(d);
    }
    const codes = [...hrp].map((c) => c.charCodeAt(0));
    const check = polymod([...codes.map((c) => c >> 5), 0, ...codes.map((c) => c & 31), ...data]);
    const spec = check === 1 ? "bech32" : check === 0x2bc830a3 ? "bech32m" : null;
    const values = data.slice(0, -6);
    if (spec === null || values.length < 1) return false;
    const version = values[0];
    const program = eightBits(values.slice(1));
    if (program === null || program.length < 2 || program.length > 40 || version > 16) return false;
    if (version === 0 && program.length !== 20 && program.length !== 32) return false;
    return (version === 0) === (spec === "bech32");
  }

  async function base58Version(text) {
    if (!/^[1-9A-HJ-NP-Za-km-z]{20,40}$/.test(text)) return null;
    let n = 0n;
    for (const c of text) n = n * 58n + BigInt(BASE58.indexOf(c));
    const bytes = [];
    while (n > 0n) {
      bytes.unshift(Number(n & 0xffn));
      n >>= 8n;
    }
    for (const c of text) {
      if (c !== "1") break;
      bytes.unshift(0);
    }
    if (bytes.length !== 25) return null;
    const raw = new Uint8Array(bytes);
    const once1 = await crypto.subtle.digest("SHA-256", raw.slice(0, 21));
    const twice = new Uint8Array(await crypto.subtle.digest("SHA-256", once1));
    for (let i = 0; i < 4; i += 1) {
      if (twice[i] !== raw[21 + i]) return null;
    }
    return raw[0];
  }

  async function addressKind(text) {
    if (typeof text !== "string") return "invalid";
    const lower = text.toLowerCase();
    if (lower.startsWith("tb1")) return segwit("tb", text) ? "testnet" : "invalid";
    if (lower.startsWith("bc1")) return segwit("bc", text) ? "mainnet" : "invalid";
    let version = null;
    try {
      version = await base58Version(text);
    } catch (e) {
      version = null;
    }
    if (version === 0x6f || version === 0xc4) return "testnet";
    if (version === 0x00 || version === 0x05) return "mainnet";
    return "invalid";
  }
  window.fbxAddress = addressKind;

  const plain = (sats) => point(sats.toString(), 8).replace(/\.?0+$/, "");
  const intentKey = (account) => `fbx-withdrawal-intent:${account}`;
  const genKey = (account) => `fbx-withdrawal-gen:${account}`;

  function lockable() {
    try {
      return Boolean(navigator.locks && typeof navigator.locks.request === "function" && window.localStorage);
    } catch (e) {
      return false;
    }
  }

  class Unreadable extends Error {}

  function stored(key) {
    try {
      return localStorage.getItem(key);
    } catch (e) {
      throw new Unreadable();
    }
  }

  function readIntent(account) {
    const raw = stored(intentKey(account));
    if (raw === null) return null;
    let v;
    try {
      v = JSON.parse(raw);
    } catch (e) {
      throw new Unreadable();
    }
    if (!v || !Number.isSafeInteger(v.client_id) || v.client_id <= 0 || v.asset !== FUNDS_ASSET || v.network !== fundsNetwork()
      || typeof v.to !== "string" || typeof v.amount !== "string") throw new Unreadable();
    return { client_id: v.client_id, asset: v.asset, network: v.network, to: v.to, amount: v.amount };
  }

  function readGen(account) {
    const raw = stored(genKey(account));
    if (raw === null) return 0;
    const n = Number(raw);
    if (raw === "" || !Number.isSafeInteger(n) || n < 0) throw new Unreadable();
    return n;
  }

  function storeIntent(account, intent) {
    const g = readGen(account);
    localStorage.setItem(intentKey(account), JSON.stringify(intent));
    localStorage.setItem(genKey(account), String(g + 1));
  }

  function clearIntent(account, clientId) {
    const now = readIntent(account);
    if (!now || now.client_id !== clientId) return true;
    const g = readGen(account);
    try {
      localStorage.setItem(genKey(account), String(g + 1));
      localStorage.removeItem(intentKey(account));
    } catch (e) {
      return false;
    }
    return true;
  }

  function unread(f, e) {
    if (!(e instanceof Unreadable)) throw e;
    if (f && s.funds === f) {
      f.w = { view: "unread" };
      renderWithdraw(f);
    }
  }

  function formView(note, typed) {
    return { view: "form", note: note || "", to: (typed && typed.to) || "", amount: (typed && typed.amount) || "" };
  }

  function intentView(note) {
    let intent;
    try {
      intent = readIntent(s.account);
      readGen(s.account);
    } catch (e) {
      if (!(e instanceof Unreadable)) throw e;
      return { view: "unread" };
    }
    return intent ? { view: "intent", note: note || "", client_id: intent.client_id } : formView(note);
  }

  function showIntent(f, note) {
    f.w = intentView(note);
    renderWithdraw(f);
    return f.w.view === "intent" ? f.w.client_id : null;
  }

  function settle(mine, promise) {
    return Promise.race([
      promise.then((r) => (r === null ? { kind: "lost" } : { kind: "answer", r }), () => ({ kind: "lost" })),
      mine.ended.then(() => ({ kind: "ended" })),
    ]);
  }

  function renderWithdraw(f) {
    const box = document.getElementById("withdraw");
    if (!box || s.funds !== f || !f.w) return;
    const w = f.w;
    if (w.view === "nolocks") {
      box.replaceChildren(el("p", { text: NO_LOCKS }));
      return;
    }
    if (w.view === "unread") {
      box.replaceChildren(el("p", { text: W_UNREADABLE }));
      return;
    }
    if (w.view === "confirm") {
      const tick = el("input", { type: "checkbox", id: "w-tick", name: "w-tick" });
      const sendButton = el("button", { type: "button", text: "Send withdrawal", disabled: "", on: { click: () => once(() => sendWithdrawal(f, w, tick)) } });
      const lines = mainnet()
        ? [el("p", { text: `Send ${fixed(w.amount, 8)} BTC on Bitcoin mainnet to ${w.to}? ${REAL_FEE} This cannot be undone once it is sent.` })]
        : [el("p", { text: `Send ${w.amount} BTC on Bitcoin testnet4 to ${w.to}? Fee: none. This cannot be undone once it is sent.` }),
          el("p", { text: W_NETWORKS })];
      if (w.live) lines.push(el("p", { text: `You already have withdrawal ${w.live.id} of ${w.live.amount} BTC to this address. Send another?` }));
      const typed = el("input", { id: "w-last4", name: "w-last4", type: "text", autocomplete: "off", spellcheck: "false", maxlength: "4" });
      const ready = () => tick.checked && (!w.fresh || typed.value === w.to.slice(-4));
      tick.addEventListener("change", () => {
        sendButton.disabled = !ready();
      });
      typed.addEventListener("input", () => {
        sendButton.disabled = !ready();
      });
      if (w.fresh) lines.push(el("p", {}, el("label", { for: "w-last4", text: NEW_ADDRESS }), typed));
      box.replaceChildren(...lines,
        el("p", {}, tick, el("label", { for: "w-tick", text: mainnet() ? "This address is from my own wallet" : "This address is from my testnet4 wallet" })),
        el("p", {}, sendButton, " ", el("button", { type: "button", text: "Edit", on: { click: () => {
          if (f.w !== w) return;
          f.w = formView("", w.typed);
          renderWithdraw(f);
        } } })));
      return;
    }
    if (w.view === "intent") {
      let intent;
      try {
        intent = readIntent(s.account);
      } catch (e) {
        return unread(f, e);
      }
      if (intent) {
        box.replaceChildren(el("p", { text: `Your withdrawal may or may not have been taken: ${intent.amount} BTC to ${intent.to}.` }),
          ...(w.note ? [el("p", { text: w.note })] : []),
          el("p", {}, el("button", { type: "button", text: "Check", on: { click: () => once(() => checkIntent(f)) } })));
        return;
      }
      f.w = formView(w.note);
    }
    if (f.w.view === "resolved") {
      box.replaceChildren(el("p", { text: f.w.text }),
        el("p", {}, el("button", { type: "button", text: "Done", on: { click: () => {
          f.w = formView("");
          renderWithdraw(f);
        } } })));
      return;
    }
    const v = f.w;
    const to = el("input", { id: "w-to", name: "w-to", type: "text", autocomplete: "off", spellcheck: "false" });
    const sum = el("input", { id: "w-amount", name: "w-amount", type: "text", inputmode: "decimal", autocomplete: "off" });
    to.value = v.to;
    sum.value = v.amount;
    box.replaceChildren(form(() => once(() => reviewWithdrawal(f)),
      el("p", {}, el("label", { for: "w-to", text: `Address (${fundsName()})` }), to),
      el("p", { id: "w-to-error" }),
      el("p", {}, el("label", { for: "w-amount", text: "Amount (BTC)" }), sum),
      el("p", { id: "w-amount-error" }),
      el("button", { type: "submit", text: "Review" })),
    el("p", { id: "w-note", text: v.note }));
  }

  function syncWithdraw(f) {
    if (!f || s.funds !== f || !f.w || f.w.view === "nolocks" || f.w.view === "unread" || f.w.view === "confirm") return;
    let intent;
    try {
      intent = readIntent(s.account);
    } catch (e) {
      return unread(f, e);
    }
    if (intent && (f.w.view !== "intent" || f.w.client_id !== intent.client_id)) {
      showIntent(f, "");
      return;
    }
    if (!intent && f.w.view === "intent") {
      const found = (f.wFirst || []).find((x) => x && x.client_id === f.w.client_id && Number.isSafeInteger(x.id));
      f.w = found ? { view: "resolved", text: `Withdrawal requested (number ${found.id}).` } : formView("");
      renderWithdraw(f);
    }
  }

  async function reviewWithdrawal(f) {
    try {
      await reviewing(f);
    } catch (e) {
      unread(f, e);
    }
  }

  async function reviewing(f) {
    const mine = s;
    const start = f.w;
    if (s.funds !== f || !start || start.view !== "form") return;
    const toText = value("w-to").trim();
    const amountText = value("w-amount").trim();
    start.to = toText;
    start.amount = amountText;
    for (const id of ["w-to-error", "w-amount-error", "w-note"]) setText(id, "");
    const still = () => s === mine && s.funds === f && f.w === start;
    if (readIntent(mine.account)) return showIntent(f, "");
    const g = readGen(mine.account);
    const rail = supportedRail(f.rails);
    if (!rail) return;
    const kind = await addressKind(toText);
    if (!still()) return;
    if (mainnet()) {
      if (kind !== "mainnet") return setText("w-to-error", W_ADDRESS_REAL[kind] || W_ADDRESS_REAL.invalid);
      if (!/^bc1/i.test(toText)) return setText("w-to-error", W_ADDRESS_REAL.legacy);
    } else if (kind !== "testnet") return setText("w-to-error", W_ADDRESS[kind] || W_ADDRESS.invalid);
    const to = /^(tb1|bc1)/i.test(toText) ? toText.toLowerCase() : toText;
    const sats = amount(amountText, 8);
    if (sats === null) return setText("w-amount-error", W_FORMAT);
    const minimum = amount(String(rail.minimum), 8);
    if (minimum !== null && sats < minimum) return setText("w-amount-error", `The amount is below the minimum of ${String(rail.minimum)} BTC.`);
    if (Date.now() - mine.balanceAt > BALANCE_FRESH_MS) return setText("w-amount-error", W_STALE);
    let balance = null;
    try {
      balance = await request("GET", "/v1/balance");
    } catch (e) {
      balance = null;
    }
    if (!still()) return;
    if (!balance || !fundsRead(balance) || typeof balance.data.btc_available !== "string" || !/^\d+$/.test(balance.data.btc_available)) {
      return setText("w-amount-error", W_STALE);
    }
    mine.balanceAt = Date.now();
    const available = BigInt(balance.data.btc_available);
    if (sats > available) return setText("w-amount-error", `The amount is more than your available ${plain(available)} BTC.`);
    let listed = null;
    try {
      listed = await request("GET", `/v1/withdrawals?limit=${FUNDS_PAGE}`);
    } catch (e) {
      listed = null;
    }
    if (!still()) return;
    if (!listed || !fundsRead(listed) || !Array.isArray(listed.data.withdrawals)) return setText("w-note", W_UNREAD);
    if (listed.data.account !== mine.account) return sessionEnded();
    const live = listed.data.withdrawals.find((x) => x && LIVE.has(x.state) && x.to === to && amount(String(x.amount), 8) === sats);
    if (readIntent(mine.account)) return showIntent(f, "");
    if (readGen(mine.account) !== g) return setText("w-note", W_CHANGED);
    const used = [...listed.data.withdrawals, ...(f.wOlder || [])].some((x) => x && x.to === to && x.state === "completed");
    f.w = { view: "confirm", to, amount: plain(sats), g, typed: { to: toText, amount: amountText },
      live: live ? { id: String(live.id), amount: String(live.amount) } : null, fresh: mainnet() && !used };
    renderWithdraw(f);
  }

  async function sendWithdrawal(f, w, tick) {
    const mine = s;
    if (s.funds !== f || f.w !== w || !tick.checked) return;
    const typed = document.getElementById("w-last4");
    if (w.fresh && (!typed || typed.value !== w.to.slice(-4))) return;
    await navigator.locks.request(LOCK, () => sending(mine, f, w, tick).catch((e) => unread(f, e)));
  }

  async function sending(mine, f, w, tick) {
    const typed = document.getElementById("w-last4");
    const open = () => s === mine && s.funds === f && !s.leaving && f.w === w && tick.checked
      && (!w.fresh || (typed !== null && typed.value === w.to.slice(-4)));
    if (!open()) return;
    if (!(await sameAccount(mine)) || !open()) return;
    const account = mine.account;
    if (readIntent(account)) return showIntent(f, "");
    if (readGen(account) !== w.g) {
      f.w = formView(W_CHANGED, w.typed);
      renderWithdraw(f);
      return;
    }
    const id = drawId();
    if (id === null) {
      f.w = formView("no free withdrawal id could be drawn; try again", w.typed);
      renderWithdraw(f);
      return;
    }
    const intent = { client_id: id, asset: FUNDS_ASSET, network: fundsNetwork(), to: w.to, amount: w.amount };
    try {
      storeIntent(account, intent);
    } catch (e) {
      if (e instanceof Unreadable) throw e;
      f.w = { view: "nolocks" };
      renderWithdraw(f);
      return;
    }
    if (showIntent(f, "") !== id) return;
    const out = await settle(mine, guarded("POST", "/v1/withdrawals", { ...intent, expect_account: account }));
    await afterAnswer(mine, f, intent, out, true);
  }

  async function sameAccount(mine) {
    const out = await settle(mine, request("GET", "/v1/session"));
    if (s !== mine) return false;
    if (out.kind !== "answer") {
      unreachable();
      return false;
    }
    const r = out.r;
    if (r.status === 200 && r.data && r.data.account === mine.account) return true;
    if (r.status === 200 || r.status === 401) sessionEnded();
    else say(errorText(r));
    return false;
  }

  async function checkIntent(f) {
    const mine = s;
    await navigator.locks.request(LOCK, () => checking(mine, f).catch((e) => unread(f, e)));
  }

  async function checking(mine, f) {
    if (s !== mine || s.funds !== f || s.leaving) return;
    if (!(await sameAccount(mine)) || s.funds !== f || s.leaving) return;
    const intent = readIntent(mine.account);
    if (!intent) {
      f.w = formView(W_NOTHING);
      renderWithdraw(f);
      return;
    }
    if (showIntent(f, "") !== intent.client_id) return;
    const out = await settle(mine, guarded("POST", "/v1/withdrawals", { ...intent, expect_account: mine.account }));
    await afterAnswer(mine, f, intent, out, false);
  }

  async function afterAnswer(mine, f, intent, out, first) {
    if (out.kind === "ended" || s !== mine) return;
    if (out.kind === "lost") return showIntent(f, "");
    const r = out.r;
    const code = r.data && r.data.code;
    if (r.status === 200 || r.status === 201) {
      const h = await settle(mine, request("GET", `/v1/withdrawals?limit=${FUNDS_PAGE}`));
      if (h.kind === "ended" || s !== mine) return;
      if (h.kind === "answer" && h.r.status === 200 && h.r.data && h.r.data.account !== mine.account) return sessionEnded();
      if (h.kind === "answer" && h.r.status === 200 && h.r.data && Array.isArray(h.r.data.withdrawals)) {
        if (s.funds === f) acceptWithdrawals(f, h.r.data);
        const found = h.r.data.withdrawals.find((x) => x && x.client_id === intent.client_id);
        if (found) {
          if (!clearIntent(mine.account, intent.client_id)) return showIntent(f, "");
          f.w = formView(`Withdrawal requested (number ${String(found.id)}).`);
          renderWithdraw(f);
          return;
        }
      }
      return showIntent(f, "");
    }
    if (r.status === 401 || (r.status === 409 && code === "account")) return sessionEnded();
    if (r.status === 403 && code === "aal") return stepUp();
    const words = r.status === 429 ? W_REFUSALS.rate
      : typeof code === "string" ? refusals.funds(code) : errorText(r);
    if (first && r.status >= 400 && r.status < 500 && r.status !== 429) {
      if (!clearIntent(mine.account, intent.client_id)) return showIntent(f, words);
      f.w = formView(words, intent);
      renderWithdraw(f);
      return;
    }
    showIntent(f, r.status >= 500 && !Object.hasOwn(W_REFUSALS, code) ? "" : words);
  }

  function resolveFromHistory(mine, f) {
    let intent = null;
    try {
      intent = lockable() ? readIntent(mine.account) : null;
    } catch (e) {
      return unread(f, e);
    }
    if (!intent || f.resolving || !(f.wFirst || []).some((x) => x && x.client_id === intent.client_id)) return;
    f.resolving = true;
    navigator.locks.request(LOCK, async () => {
      if (s !== mine || s.funds !== f || s.leaving) return;
      try {
        clearIntent(mine.account, intent.client_id);
      } catch (e) {
        return unread(f, e);
      }
      syncWithdraw(f);
    }).catch(() => {}).finally(() => {
      f.resolving = false;
    });
  }

  function acceptWithdrawals(f, data) {
    const listed = data.withdrawals.filter((x) => x && typeof x === "object" && Number.isSafeInteger(x.id) && x.id > 0);
    const next = Number.isSafeInteger(data.next) && data.next > 0 ? data.next : null;
    f.wFirst = listed;
    const key = JSON.stringify([listed, next]);
    if (key === f.wKey) return;
    f.wKey = key;
    f.wOlder = [];
    f.wNext = next;
    renderWithdrawals(f);
  }

  function attemptsOf(x) {
    return (Array.isArray(x.attempts) ? x.attempts : []).filter((a) => a && typeof a === "object");
  }

  function withdrawalWords(x) {
    switch (x.state) {
      case "requested":
        return "Requested: waiting to be sent.";
      case "sending":
        return "Being sent.";
      case "in_flight": {
        const sent = attemptsOf(x).filter((a) => a.txid !== null && a.txid !== undefined)
          .sort((a, b) => Number(b.attempt) - Number(a.attempt))[0];
        if (!sent) return "Being sent.";
        const n = sent.confirmations;
        const count = n === null || n === undefined ? "not yet confirmed" : n === 1 ? "1 confirmation" : `${String(n)} confirmations`;
        return `Sent: transaction ${String(sent.txid)}, ${count}.`;
      }
      case "completed": {
        const landed = attemptsOf(x).find((a) => a.block && typeof a.block === "object");
        return landed ? `Completed: transaction ${String(landed.txid)}, in block ${String(landed.block.height)}.` : "Completed.";
      }
      case "cancelled":
        return "Cancelled: the amount is back in your available balance.";
      case "failed":
        return "Failed. The held amount is back in your available balance.";
      case "ambiguous":
        return AMBIGUOUS;
      default:
        return `${String(x.state)}.`;
    }
  }

  window.fbxWithdrawalWords = withdrawalWords;

  function withdrawalStatus(x) {
    switch (x.state) {
      case "requested":
        return "Requested: waiting to be sent";
      case "sending":
        return "Being sent";
      case "in_flight": {
        const sent = attemptsOf(x).filter((a) => a.txid !== null && a.txid !== undefined)
          .sort((a, b) => Number(b.attempt) - Number(a.attempt))[0];
        const n = sent && sent.confirmations;
        return !sent ? "Being sent" : n === null || n === undefined ? "Sent, not yet confirmed" : `Sent, ${n === 1 ? "1 confirmation" : `${String(n)} confirmations`}`;
      }
      case "completed":
        return "Completed";
      case "cancelled":
        return "Cancelled: the amount is back in your available balance";
      case "failed":
        return "Failed: the held amount is back in your available balance";
      case "ambiguous":
        return AMBIGUOUS;
      default:
        return "Recorded";
    }
  }
  window.fbxFundsStatus = withdrawalStatus;

  function withdrawalRow(x) {
    const attempts = attemptsOf(x);
    const landed = attempts.find((a) => a.block && typeof a.block === "object");
    const sent = attempts.filter((a) => a.txid !== null && a.txid !== undefined).sort((a, b) => Number(b.attempt) - Number(a.attempt))[0];
    const when = landed ? `block ${String(landed.block.height)}` : "not in a block yet";
    const id = (landed && landed.txid) || (sent && sent.txid) || null;
    const more = [el("span", { class: "fr-to" }, "to ", shortId(x.to, "to"))];
    if (x.state === "requested") more.push(el("button", { type: "button", text: "Cancel", on: { click: () => once(() => cancelWithdrawal(x.id)) } }));
    return fundsRow("Withdrawal", x.amount, x.asset, withdrawalStatus(x), when, id, more);
  }

  function withdrawalLine(x) {
    if (mainnet()) return withdrawalRow(x);
    const li = el("li", {}, el("span", { text: `Withdrawal ${x.id}: ${String(x.amount)} ${String(x.asset)} to ${String(x.to)}. ${withdrawalWords(x)}` }));
    if (x.state === "requested") li.append(" ", el("button", { type: "button", text: "Cancel", on: { click: () => once(() => cancelWithdrawal(x.id)) } }));
    return li;
  }

  function renderWithdrawals(f) {
    const list = document.getElementById("withdrawals");
    if (!list || !f.wFirst || s.funds !== f) return;
    list.replaceChildren(...[...f.wFirst, ...f.wOlder].map(withdrawalLine));
    const older = document.getElementById("withdrawals-older");
    if (older) older.hidden = f.wNext === null;
  }

  async function showOlderWithdrawals() {
    const mine = s;
    const f = mine.funds;
    if (!f || f.wNext === null || f.wOlderBusy) return;
    const before = f.wNext;
    const key = f.wKey;
    f.wOlderBusy = true;
    let r;
    try {
      r = await request("GET", `/v1/withdrawals?limit=${FUNDS_PAGE}&before=${before}`);
    } catch (e) {
      return;
    } finally {
      f.wOlderBusy = false;
    }
    if (s !== mine || s.funds !== f || f.wKey !== key || f.wNext !== before || !fundsRead(r) || !Array.isArray(r.data.withdrawals)) return;
    if (r.data.account !== mine.account) return sessionEnded();
    f.wOlder.push(...r.data.withdrawals.filter((x) => x && typeof x === "object" && Number.isSafeInteger(x.id) && x.id > 0));
    f.wNext = Number.isSafeInteger(r.data.next) && r.data.next > 0 ? r.data.next : null;
    renderWithdrawals(f);
  }

  async function cancelWithdrawal(id) {
    const mine = s;
    if (!Number.isSafeInteger(id) || id <= 0) return;
    const r = await guarded("DELETE", `/v1/withdrawals/${id}`, { expect_account: mine.account });
    if (s !== mine) return;
    if (r && r.status === 409 && r.data && r.data.code === "account") return sessionEnded();
    if (r === null || r.status >= 500) setText("w-cancel", "Outcome unknown: reading your withdrawals; the cancel is not sent again.");
    else if (r.status === 200) setText("w-cancel", `Withdrawal ${id} cancelled.`);
    else if (r.status === 409 && r.data && r.data.code === "state") setText("w-cancel", "Too late to cancel: it is already being sent.");
    else if (r.status === 404) setText("w-cancel", "No such withdrawal.");
    else if (r.status === 429) setText("w-cancel", W_REFUSALS.rate);
    else return afterWriteError(r);
    const f = mine.funds;
    if (f && !f.polling) {
      if (f.timer) clearTimeout(f.timer);
      pollFunds();
    }
    await refresh();
  }

  window.addEventListener("storage", (e) => {
    if (e.key !== null && !String(e.key).startsWith("fbx-withdrawal-")) return;
    syncWithdraw(s.funds);
  });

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
      s.interval = Math.max(backOff(s.interval), (r.retryAfter || 0) * 1000);
      s.rateUntil = performance.now() + s.interval;
      connection.textContent = "too many requests; reading less often";
    } else if (r.status >= 500) {
      outage(r);
    } else {
      connection.textContent = errorText(r);
    }
    return false;
  }

  function orderWords(o) {
    const queued = (o.queued || []).map((q) => (q && q.request) || "request");
    return [`order ${o.id}`, `seq ${o.seq}`, TIF_WORDS[String(o.tif)] || String(o.tif),
      o.batch === null || o.batch === undefined ? "in the open batch" : `batch ${o.batch}`,
      ...(queued.length ? [`queued: ${queued.join(", ")}`] : []), `fee reserve ${amounts.usdt(o.fee_reserved)}`].join(" · ");
  }

  function keepFocus(list, fill) {
    const was = list.contains(document.activeElement) ? document.activeElement : null;
    const kind = was && was.dataset.cancel ? "cancel" : "receipt";
    const had = was ? was.dataset[kind] : undefined;
    const index = had ? [...list.querySelectorAll(`[data-${kind}]`)].indexOf(was) : -1;
    const top = had ? was.getBoundingClientRect().top : 0;
    fill();
    if (!had) return;
    const nodes = [...list.querySelectorAll(`[data-${kind}]`)];
    const node = nodes.find((n) => n.dataset[kind] === had) || (kind === "cancel" ? null : nodes[Math.min(index, nodes.length - 1)]);
    if (!node && kind === "cancel") return orderGone(had);
    if (!node) return;
    node.focus({ preventScroll: true });
    const moved = node.getBoundingClientRect().top - top;
    if (moved) scrollerOf(node).scrollBy(0, moved);
  }

  function orderGone(order) {
    const heading = document.getElementById("h-c-orders");
    if (heading) {
      heading.tabIndex = -1;
      heading.focus();
    }
    if (s.statusOrder === String(order)) return;
    say(`order ${order} is no longer open`);
  }

  function scrollerOf(node) {
    for (let n = node.parentElement; n && n !== document.body; n = n.parentElement) {
      const y = getComputedStyle(n).overflowY;
      if ((y === "auto" || y === "scroll") && n.scrollHeight > n.clientHeight) return n;
    }
    return document.scrollingElement;
  }

  function renderOrders(orders) {
    s.openCount = orders.length;
    s.orders = orders;
    const list = document.getElementById("open-orders");
    if (!list) return;
    keepFocus(list, () => list.replaceChildren(...orders.map((o) => el("li", {},
      el("span", { class: `tag ${o.side === "sell" ? "sell" : "buy"}`, text: o.side === "sell" ? "Sell" : "Buy" }),
      el("span", { class: "what" }, el("span", { class: "main", text: `${price(o.price)} × ${size(o.lots)} BTC` }), el("span", { class: "sub", text: orderWords(o) })),
      el("span", { class: "row-actions" },
        el("button", { type: "button", text: "Receipt", "aria-label": `Receipt of order ${o.id}`, "aria-haspopup": "dialog", "data-receipt": `o:${o.id}`,
          on: { click: () => openReceipt(`o:${o.id}`, o.id, null) } }),
        el("button", { type: "button", text: "Cancel", "aria-label": `Cancel order ${o.id}`, "data-cancel": String(o.id), on: { click: () => once(() => cancel(o.id)) } }))))));
    const n = orders.length;
    setText("orders-count", String(n));
    const box = document.getElementById("cancel-confirm");
    if (box && !box.hidden) askWords();
    const empty = document.getElementById("orders-empty");
    if (empty) empty.hidden = n > 0;
    for (const id of ["wait-note", "wait-line"]) setText(id, orders.some((o) => o.tif === "gtc") ? WAITS : "");
    setText("orders-summary", n ? `${n} open order${n === 1 ? "" : "s"} · ${price(orders[0].price)} × ${size(orders[0].lots)}` : "No open orders");
    followReceipt();
  }

  async function readHistory(mine) {
    for (let page = 0; page < 1000; page += 1) {
      const c = s.cursor;
      const r = await request("GET", `/v1/history?from_gen=${encodeURIComponent(c.gen)}&from_seq=${encodeURIComponent(c.seq)}`);
      if (s !== mine) return "failed";
      if (r.status === 409 && r.data && r.data.code === "off_chain") {
        s.entries.clear();
        s.revision += 1;
        s.historyWhole = false;
        dropCsv(s);
        s.known.clear();
        s.byClient.clear();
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
        s.revision += 1;
        const id = e.body && e.body.client_id;
        if ((e.kind === "order_accepted" || e.kind === "order_rejected") && Number.isSafeInteger(id)) {
          s.known.add(id);
          s.byClient.set(id, e);
        }
      }
      if (r.data.next === null) {
        s.historyWhole = true;
        renderHistory();
        return "done";
      }
      s.cursor = r.data.next;
    }
    s.historyWhole = false;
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
        return `Order rejected: ${b.side} ${size(b.lots)} BTC at ${price(b.price)} USDT: ${refusals.order(b.reason)}`;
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
        return `A queued ${b.request} of order ${b.order} was refused: ${refusals.order(b.reason)}`;
      case "cancel_all":
        return `Cancel all: ${(b.cancelled || []).length} cancelled, ${(b.queued || []).length} queued`;
      case "balance":
        return `Balance ${b.asset}: ${b.asset === "BTC" ? amounts.btc(b.available) : amounts.usdt(b.available)} available, ${b.asset === "BTC" ? amounts.btc(b.reserved) : amounts.usdt(b.reserved)} reserved`;
      case "fill":
        return `Fill of order ${b.order}: ${size(b.lots)} BTC at ${price(b.price)} USDT, fee ${amounts.usdt(b.fee)} USDT`;
      case "rotation":
        return `Tie rotation number ${b.number}`;
      default:
        return custodyWords(e.kind, b);
    }
  }

  const CUSTODY_WORDS = {
    deposit_address: "Deposit address made",
    deposit_credited: "Deposit credited",
    deposit_suspense: "Deposit received, not credited",
    deposit_quarantined: "Deposit received, not credited",
    deposit_removed: "Deposit removed: the block was replaced",
    suspense_credited: "Held deposit credited",
    withdrawal_requested: "Withdrawal requested",
    withdrawal_cancelled: "Withdrawal cancelled",
    attempt_authorized: "Withdrawal authorized",
    withdrawal_prepared: "Withdrawal prepared",
    withdrawal_broadcast: "Withdrawal broadcast",
    withdrawal_sent: "Withdrawal sent",
    withdrawal_completed: "Withdrawal completed",
    withdrawal_failed: "Withdrawal failed",
    withdrawal_reopened: "Withdrawal reopened",
    attempt_resolved: "Withdrawal checked by the operators",
  };

  function custodyWords(kind, b) {
    const words = Object.hasOwn(CUSTODY_WORDS, kind) ? CUSTODY_WORDS[kind] : "Account record";
    const units = b && (b.amount !== undefined ? b.amount : b.identity && b.identity.amount);
    const asset = b && (b.asset || (typeof b.rail === "string" ? b.rail.split("/")[0] : null));
    if (units === undefined || units === null || (asset !== "BTC" && asset !== "USDT")) return words;
    return `${words}: ${asset === "BTC" ? amounts.btc(units) : amounts.usdt(units)} ${asset}`;
  }

  function renderHistory() {
    const list = document.getElementById("history-list");
    if (!list) return;
    const all = [...s.entries.values()].sort((a, b) => b.position.seq - a.position.seq);
    const firstFill = document.getElementById("guest-first-fill");
    if (firstFill) firstFill.hidden = !all.some((entry) => entry.kind === "fill");
    const firstOrder = document.getElementById("guest-first-order");
    if (firstOrder) firstOrder.hidden = all.some((entry) => entry.kind === "order_accepted");
    const kind = fieldValue("history-kind") || "all";
    const term = fieldValue("history-search").trim().toLowerCase();
    const matching = all.filter((e) => (kind === "all" || kindOf(e) === kind) && (!term || searchText(e).includes(term)));
    const shown = matching.slice(0, HISTORY_SHOWN);
    keepFocus(list, () => list.replaceChildren(...shown.map(entryItem)));
    setText("history-shown", matching.length > shown.length
      ? `${shown.length} newest of ${matching.length} matching entries shown, of ${all.length} loaded; narrow the search or use Download CSV`
      : `${shown.length} of ${all.length} entr${all.length === 1 ? "y" : "ies"} shown`);
    const empty = document.getElementById("history-empty");
    if (empty) empty.hidden = !(all.length && !matching.length);
    const newest = all.slice(0, HISTORY_SHOWN);
    const recent = mainnet() ? newest.filter((e) => e.kind !== "balance") : newest;
    document.getElementById("recent").replaceChildren(...recent.slice(0, RECENT_SHOWN).map((e) => el("li", { text: describe(e) })));
    setText("show-all", `Show all ${s.entries.size}`);
    setText("history-count", `${s.entries.size} entr${s.entries.size === 1 ? "y" : "ies"}, newest first`);
    renderExport();
    followReceipt();
  }

  function fieldValue(id) {
    const node = document.getElementById(id);
    return node ? node.value : "";
  }

  function kindOf(e) {
    const k = String(e.kind);
    if (k === "fill") return "fills";
    if (k.startsWith("order_") || k.startsWith("request_") || k === "cancel_all" || k === "fee_released") return "orders";
    if (k.startsWith("deposit_") || k === "suspense_credited") return "deposits";
    if (k.startsWith("withdrawal_") || k.startsWith("attempt_")) return "withdrawals";
    return "other";
  }

  function searchText(e) {
    const traded = kindOf(e) === "orders" || kindOf(e) === "fills";
    return [describe(e), traded && s.market ? String(s.market.market) : "", movedOf(e, e.body || {})[1], `record ${e.position.seq}`, e.time].join(" ").toLowerCase();
  }

  function orderOf(e) {
    const b = e.body || {};
    if (e.kind === "order_accepted") return e.position.seq;
    return ORDER_KINDS.has(e.kind) && Number.isSafeInteger(b.order) ? b.order : null;
  }

  function entryItem(e) {
    const order = orderOf(e);
    if (order === null && e.kind !== "order_rejected") return el("li", { text: describe(e) });
    const key = `h:${e.position.gen}:${e.position.seq}`;
    return el("li", {}, el("button", { type: "button", class: "entry", "aria-haspopup": "dialog", "data-receipt": key, text: describe(e),
      on: { click: () => openReceipt(key, order, order === null ? e : null) } }));
  }

  function namesOrder(e, n) {
    if (orderOf(e) === n) return true;
    if (e.kind === "order_replaced" && e.position.seq === n) return true;
    return e.kind === "cancel_all" && Array.isArray(e.body && e.body.cancelled) && e.body.cancelled.includes(n);
  }

  function whole(v) {
    return /^\d+$/.test(String(v)) ? BigInt(String(v)) : null;
  }

  function fillTotals(fills) {
    let lots = 0n;
    let value = 0n;
    let fee = 0n;
    for (const f of fills) {
      const [l, p, c] = [whole(f.body.lots), whole(f.body.price), whole(f.body.fee)];
      if (l === null || p === null || c === null) return null;
      lots += l;
      value += l * p;
      fee += c;
    }
    return { lots, value, fee };
  }

  function receiptEnd(n, records, opening) {
    const end = records.find((e) => ENDINGS.has(e.kind) && !(e.kind === "order_replaced" && e.position.seq === n));
    let left = opening ? whole(opening.body.lots) : null;
    let filled = 0n;
    for (const e of records) {
      if (e === end) break;
      if (e.kind === "fill") {
        const l = whole(e.body.lots);
        filled = l === null || filled === null ? null : filled + l;
        left = l === null || left === null ? null : left - l;
      } else if (e.kind === "order_modified") {
        left = whole(e.body.lots);
      }
    }
    if (end) {
      const words = end.kind === "order_cancelled" ? "Cancelled" : end.kind === "cancel_all" ? "Cancelled by Cancel all" : end.kind === "order_expired" ? "Expired" : `Replaced by order ${end.position.seq}`;
      const part = filled !== null && filled > 0n && left !== null ? `, ${size(filled)} of ${size(filled + left)} BTC filled` : "";
      return `${words} at ${end.time}${part}`;
    }
    if (filled !== null && filled > 0n && left !== null && left <= 0n) return "Filled";
    const open = s.orders.find((o) => o.id === n);
    if (open) return `Still open: ${size(open.lots)} BTC left at ${price(open.price)} USDT`;
    return "How it ended is not in the history the page has read";
  }

  function receiptTotals(t) {
    const average = t.value % t.lots === 0n ? `${price(t.value / t.lots)} USDT`
      : `not shown: ${amounts.usdt(t.value)} USDT for ${size(t.lots)} BTC is not a whole number of 0.01 USDT per BTC`;
    const row = (term, label, text) => [el("dt", { text: term }), el("dd", { "aria-label": label, text })];
    return el("dl", { class: "receipt-totals", "aria-label": "Totals" },
      ...row("Filled", "Filled quantity", `${size(t.lots)} BTC`), ...row("Value (price × size)", "Total value", `${amounts.usdt(t.value)} USDT`),
      ...row("Average price", "Average price", average), ...row("Fees", "Total fee", `${amounts.usdt(t.fee)} USDT`));
  }

  function receiptParts(n, refused) {
    if (refused) {
      const b = refused.body || {};
      return { title: "Receipt for a refused order", records: [refused], opening: refused, end: `Refused: ${refusals.order(b.reason)}`, totals: null };
    }
    const records = oldestFirst().filter((e) => namesOrder(e, n));
    const opening = records.find((e) => (e.kind === "order_accepted" || e.kind === "order_replaced") && e.position.seq === n) || null;
    const fills = records.filter((e) => e.kind === "fill");
    const totals = fills.length ? fillTotals(fills) : null;
    return { title: `Receipt for order ${n}`, records, opening, fills, totals, end: receiptEnd(n, records, opening) };
  }

  function receiptBody(n, refused) {
    const r = receiptParts(n, refused);
    const notes = [];
    if (!s.historyWhole) notes.push(RECEIPT_UNREAD);
    if (!r.opening) notes.push("The order's acceptance is not in the history the page has read.");
    if (r.fills && r.fills.length && !r.totals) notes.push("The totals cannot be worked out from these records.");
    return { title: r.title, nodes: [...notes.map((text) => el("p", { class: "hint", text })),
      el("p", { class: "receipt-end", "aria-label": "Outcome", text: r.end }),
      ...(r.totals ? [receiptTotals(r.totals)] : []),
      el("ul", { class: "list what", "aria-label": "Order records" },
        ...r.records.map((e) => el("li", {}, el("span", { class: "main", text: describe(e) }), el("span", { class: "sub", text: `record ${e.position.seq} · ${e.time}` }))))] };
  }

  const bodyText = (nodes) => nodes.map((x) => x.textContent).join("\n");

  function openReceipt(key, n, refused) {
    if (!trading || document.getElementById("receipt")) return;
    const first = receiptBody(n, refused);
    const body = el("div", { class: "receipt-body" }, ...first.nodes);
    const box = el("dialog", { id: "receipt", class: "receipt", "aria-labelledby": "receipt-title" },
      el("div", { class: "card-head" }, el("h3", { id: "receipt-title", text: first.title }),
        el("button", { type: "button", text: "Close", on: { click: () => box.close() } })),
      body);
    const mine = s;
    mine.receipt = { n, refused, body, text: bodyText(first.nodes), signal: receiptSignal(n) };
    box.addEventListener("close", () => {
      if (mine.receipt && mine.receipt.body === body) mine.receipt = null;
      box.remove();
      const node = [...document.querySelectorAll("[data-receipt]")].find((x) => x.dataset.receipt === key);
      if (node) node.focus();
    });
    trading.append(box);
    box.showModal();
  }

  function receiptSignal(n) {
    const open = s.orders.find((o) => o.id === n);
    return `${s.revision}|${s.historyWhole}|${open ? `${open.lots}@${open.price}` : "-"}`;
  }

  function followReceipt() {
    const r = s.receipt;
    if (!r || r.refused || !r.body.isConnected) return;
    const signal = receiptSignal(r.n);
    if (signal === r.signal) return;
    r.signal = signal;
    const next = receiptBody(r.n, null).nodes;
    const text = bodyText(next);
    if (text === r.text) return;
    const box = r.body.parentElement;
    const top = box.scrollTop;
    r.body.replaceChildren(...next);
    r.text = text;
    box.scrollTop = top;
  }

  function oldestFirst() {
    return [...s.entries.values()].sort((a, b) => a.position.seq - b.position.seq);
  }

  function renderExport() {
    const button = document.getElementById("history-csv");
    if (!button) return;
    const rows = oldestFirst();
    button.disabled = rows.length === 0;
    if (!rows.length) return setText("history-csv-hint", CSV_NOTHING);
    const n = rows.length;
    const rest = s.historyWhole ? "" : "; the page has not read the rest of your history yet, so the file stops here";
    const listed = n > HISTORY_SHOWN ? `; the History list shows the newest ${HISTORY_SHOWN}` : "";
    setText("history-csv-hint", `${n} entr${n === 1 ? "y" : "ies"} in the file, records ${rows[0].position.seq} to ${rows[n - 1].position.seq}, oldest first${rest}${listed}`);
  }

  function csvCell(value) {
    const text = value === undefined || value === null ? "" : String(value);
    const safe = !CSV_NUMBER.test(text) && CSV_FORMULA.test(text) ? `'${text}` : text;
    return /[",\r\n]/.test(safe) ? `"${safe.replaceAll('"', '""')}"` : safe;
  }

  function csvText(rows) {
    return rows.map((row) => row.map(csvCell).join(",")).join("\r\n") + "\r\n";
  }

  window.fbxCsv = { cell: csvCell, text: csvText };

  function exactUnits(units, places) {
    const text = point(String(units), places);
    return text === "?" ? String(units) : text;
  }

  function movedOf(e, b) {
    if (e.kind === "faucet_credit") {
      const c = b.credits || [];
      return c.length === 1 && (c[0].asset === "BTC" || c[0].asset === "USDT") ? [exactUnits(c[0].amount, scaleOf(c[0].asset)), c[0].asset] : ["", ""];
    }
    if (e.kind === "fee_released") return [exactUnits(b.released, 6), "USDT"];
    if (e.kind === "balance") return ["", b.asset];
    const units = b.amount !== undefined ? b.amount : b.identity && b.identity.amount;
    const asset = b.asset || (typeof b.rail === "string" ? b.rail.split("/")[0] : "");
    if (units === undefined || units === null || (asset !== "BTC" && asset !== "USDT")) return ["", asset];
    return [exactUnits(units, scaleOf(asset)), asset];
  }

  function csvRow(e) {
    const b = e.body || {};
    const given = (v) => v !== undefined && v !== null;
    const [moved, asset] = movedOf(e, b);
    const order = given(b.order) ? b.order : e.kind === "order_accepted" ? e.position.seq : "";
    return [e.position.gen, e.position.seq, e.kind, given(b.side) ? b.side : "", given(b.price) ? exactUnits(b.price, 2) : "",
      given(b.lots) ? size(b.lots) : "", moved, asset, e.kind === "fill" && given(b.fee) ? exactUnits(b.fee, 6) : "", order, e.time, describe(e)];
  }

  function downloadHistory() {
    const rows = oldestFirst();
    if (!rows.length) return;
    const first = rows[0].position;
    const last = rows[rows.length - 1].position;
    dropCsv(s);
    s.csvUrl = URL.createObjectURL(new Blob([csvText([CSV_COLUMNS, ...rows.map(csvRow)])], { type: "text/csv;charset=utf-8" }));
    const link = el("a", { href: s.csvUrl, download: `fbx-activity-${first.gen}-${first.seq}-to-${last.gen}-${last.seq}.csv`, hidden: "" });
    document.body.append(link);
    link.click();
    link.remove();
  }

  function outcomeOf(e) {
    if (e.kind === "order_accepted") return `accepted as order ${e.position.seq}`;
    return `rejected: ${refusals.order(e.body.reason)}`;
  }

  function resolvePending() {
    for (const [id, p] of s.pending) {
      const e = s.byClient.get(id);
      if (!e) continue;
      if (e.kind === "order_accepted") noteFirstOrder(id);
      if (p.timer) clearTimeout(p.timer);
      s.pending.delete(id);
      if (p.unknown || p.auto) orderSay(`order found: ${outcomeOf(e)}`);
    }
    if (s.historyWhole && s.firstOrderCandidate !== null && s.byClient.has(s.firstOrderCandidate)) {
      s.firstOrderChecked = true;
      const first = Array.from(s.entries.values()).find((entry) => entry.kind === "order_accepted");
      if (first && first.body.client_id === s.firstOrderCandidate) visitorEvent("first_order_placed", viewName());
      s.firstOrderCandidate = null;
    }
    renderPending();
  }

  function noteFirstOrder(clientId) {
    if (!s.firstOrderChecked && s.firstOrderCandidate === null) s.firstOrderCandidate = clientId;
  }

  function renderPending() {
    const line = document.getElementById("pending-order");
    if (!line) return;
    const waiting = [...s.pending.values()].find((p) => p.unknown || p.auto);
    if (!waiting) {
      line.textContent = "";
      return;
    }
    const o = waiting.order;
    const what = `${o.side} ${size(o.lots)} BTC at ${price(o.price)} USDT, ${o.tif.toUpperCase()}, order number ${o.client_id}`;
    const known = waiting.unknown ? "outcome unknown" : "not placed yet";
    const next = waiting.auto ? "it is sent again on the same order number by itself" : "Retry sends it again on the same order number";
    line.textContent = `Order not confirmed yet: ${what}; ${known}; ${next}.`;
  }

  function errorText(r) {
    const code = r.data && r.data.code;
    if (r.status >= 500) return UNAVAILABLE[code] || UNAVAILABLE.unavailable;
    if (r.status === 409) return refusals.order(code);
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
    s.warned = false;
    const unknown = [...s.pending].find(([, p]) => p.unknown);
    if (unknown) return orderSayWith("an earlier order's outcome is still unknown: retry it, or wait until it is found", "Retry", () => once(() => retry(unknown[0])));
    if (s.pending.size) return orderSay("wait for your last order's answer");
    const f = formOrder();
    if (f.refusal) return orderSay(f.refusal);
    if (f.warning) return warn(f.warning);
    await sendNew(f.fields);
  }

  function formOrder() {
    const ticks = amounts.ticks(value("price"));
    if (ticks === null) return { refusal: "the price must be a whole number of 0.01 USDT, above zero" };
    const lots = amounts.lots(value("size"));
    if (lots === null) return { refusal: `the size must be a whole number of 0.0001 BTC, above zero and at most ${size(s.market.max_lots)} BTC` };
    const side = sideOf();
    const fields = { side, price: Number(ticks), lots: Number(lots), tif: tifOf().toLowerCase() };
    return { fields, warning: precheck(side, BigInt(ticks), BigInt(lots)) };
  }

  function warn(warning) {
    const mine = s;
    orderSayWith(`not sent yet: ${warning}. Send anyway to let the exchange decide.`, "Send anyway", () => {
      if (s === mine) once(() => sendAnyway(warning));
    });
    mine.warned = true;
  }

  async function sendAnyway(shown) {
    const f = formOrder();
    if (f.refusal) return orderSay(f.refusal);
    if (f.warning && f.warning !== shown) return warn(f.warning);
    await sendNew(f.fields);
  }

  async function sendNew(fields) {
    s.warned = false;
    if (s.pending.size) return orderSay("wait for your last order's answer");
    const id = drawId();
    if (id === null) return orderSay("no free order id could be drawn; try again");
    const order = { client_id: id, ...fields };
    s.pending.set(id, { order, account: s.account, unknown: false, auto: false, attempt: 0, timer: null, backoff: 0, rateUntil: 0 });
    await sendPlace(id);
  }

  function retry(id) {
    const p = s.pending.get(id);
    const wait = p ? p.rateUntil - performance.now() : 0;
    if (wait > 0) return orderSay(`too many requests: the order not confirmed yet is sent again on the same order number by itself in ${seconds(Math.ceil(wait / 1000) * 1000)}`);
    return sendPlace(id);
  }

  async function sendPlace(id) {
    const mine = s;
    const p = mine.pending.get(id);
    if (!p) return;
    if (p.timer) clearTimeout(p.timer);
    p.timer = null;
    if (p.account !== mine.account) {
      mine.pending.delete(id);
      renderPending();
      return orderSay("order not sent: you are now signed in as a different account");
    }
    p.attempt += 1;
    const attempt = p.attempt;
    const current = () => s === mine && mine.pending.get(id) === p && p.attempt === attempt;
    const r = await guarded("POST", "/v1/orders", p.order);
    if (!current()) return;
    if (r !== null && r.status < 500 && p.unknown && r.status !== 200 && r.status !== 409 && r.status !== 401) {
      renderPending();
      if (r.status === 429) {
        const wait = waitAfter(r, p);
        p.rateUntil = performance.now() + wait;
        p.timer = setTimeout(() => sendPlace(id), wait);
        orderSay("too many requests: the order not confirmed yet is sent again on the same order number by itself");
        return;
      }
      afterWriteError(r);
      if (mine.pending.has(id)) orderSayWith("outcome unknown: your order may or may not be placed", "Retry", () => once(() => retry(id)));
      return;
    }
    if (r !== null && r.status < 500) {
      mine.pending.delete(id);
      renderPending();
      if (r.status === 200 && r.data.reply === "accepted") {
        noteFirstOrder(id);
        orderSay(`accepted as order ${r.data.order}`);
      } else if (r.status === 409) orderSay(`rejected: ${await orderRefusal(r.data && r.data.code, p.order)}`);
      else return afterWriteError(r);
      await readSoon(mine);
      return;
    }
    p.unknown = p.unknown || unknownOutcome(r);
    const status = await statusOf();
    if (!current()) return;
    if (stateOf(status) === "serving" && !p.unknown && !p.auto) {
      mine.pending.delete(id);
      renderPending();
      return afterWriteError(r);
    }
    if (stateOf(status) === "serving" && !mine.outage && !p.auto) {
      renderPending();
      orderSay("outcome unknown: reading your orders and history");
      await refresh();
      if (mine.pending.has(id)) orderSayWith("outcome unknown: your order may or may not be placed", "Retry", () => once(() => retry(id)));
      return;
    }
    p.auto = true;
    p.timer = setTimeout(() => sendPlace(id), waitAfter(r, p));
    renderPending();
    const known = p.unknown ? "outcome unknown" : "not placed yet";
    if (stateOf(status) === "serving") {
      orderSay(`order not confirmed yet: ${known}; the page reads your history and sends it again on the same order number by itself`);
      if (!mine.outage) return readSoon(mine);
      if (!observe(mine, status)) armPoll(mine, status);
      return;
    }
    orderSay(`order not confirmed yet: ${known}; the exchange is not serving, so the page sends it again on the same order number by itself`);
    outage(r, status);
  }

  async function guarded(method, path, body) {
    const mine = s;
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
      if (fresh.status === 401) {
        if (s === mine) sessionEnded();
        return null;
      }
      if (fresh.status !== 200) return null;
      if (!fresh.data || fresh.data.account !== mine.account) {
        if (s === mine) sessionEnded();
        return null;
      }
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
    if (mine.keysTimer) clearTimeout(mine.keysTimer);
    mine.keysTimer = null;
    if (!keepNew) document.getElementById("new-key")?.replaceChildren();
    let r;
    try {
      r = await request("GET", "/v1/keys");
    } catch (e) {
      if (s === mine) say("the keys could not be read; refresh to try again");
      return;
    }
    if (s !== mine) return;
    if (!handleRead(r)) {
      if (r.status === 429 && !mine.leaving) {
        if (mine.keysTimer) clearTimeout(mine.keysTimer);
        mine.keysTimer = setTimeout(() => {
          mine.keysTimer = null;
          if (s === mine && !mine.leaving) readKeys(true);
        }, mine.interval);
      }
      return;
    }
    renderKeys(Array.isArray(r.data && r.data.keys) ? r.data.keys : []);
  }

  function renderKeys(keys) {
    const body = document.getElementById("keys");
    if (!body) return;
    const shown = keys.filter((k) => KEY_ID.test(k.id));
    document.getElementById("keys-table").hidden = !shown.length;
    document.getElementById("keys-empty").hidden = shown.length > 0;
    document.getElementById("keys-suspended").hidden = !shown.some((k) => k.state === "suspended");
    body.replaceChildren(...shown.map((k) => {
      const addresses = Array.isArray(k.addresses) ? k.addresses.map(String) : [];
      const ranges = Array.isArray(k.ranges) ? k.ranges.map(String) : [];
      const permissions = Array.isArray(k.permissions) ? k.permissions.map(String) : [String(k.scope)];
      const pending = k.pending && Array.isArray(k.pending.permissions) ? ` (pending: ${k.pending.permissions.map(String).join(", ")})` : "";
      const buttons = [];
      if (k.state === "suspended") buttons.push(el("button", { type: "button", text: "Re-enable", on: { click: () => once(() => keyAction("POST", `/v1/keys/${k.id}/confirm`, "key re-enabled")) } }));
      if (addresses.length) buttons.push(el("button", { type: "button", text: "Clear addresses", on: { click: () => once(() => keyAction("DELETE", `/v1/keys/${k.id}/addresses`, "addresses cleared")) } }));
      if (k.state !== "revoked") buttons.push(el("button", { type: "button", text: "Revoke", on: { click: () => once(() => keyAction("DELETE", `/v1/keys/${k.id}`, "key revoked")) } }));
      return el("tr", {},
        el("td", { text: k.id }),
        el("td", { "aria-label": "Permissions", text: permissions.join(", ") + pending }),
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
    if (r.status === 202 && r.data && r.data.done === false) {
      say("key access ended. The exchange is recording the revocation.");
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

  function afterWriteError(r, order) {
    if (r.status === 401) return sessionEnded();
    if (r.status === 403 && r.data && r.data.code === "aal") return stepUp();
    say(errorText(r), order);
  }

  async function cancel(order) {
    const r = await guarded("DELETE", `/v1/orders/${order}`);
    if (unknownOutcome(r)) {
      say(`order ${order} cancel: outcome unknown; reading your orders; the cancel is not sent again`, order);
      if (r !== null) outage(r);
      return refresh();
    }
    if (r.status === 200 && r.data.reply === "queued") say("cancel queued: it applies after this batch's outcome, unless the outcome fills the order", order);
    else if (r.status === 200) say(`order ${order} cancelled`, order);
    else if (r.status === 409) say(`not cancelled: ${refusals.order(r.data && r.data.code)}`, order);
    else return afterWriteError(r, order);
    await refresh();
  }

  async function cancelAll() {
    const r = await guarded("DELETE", "/v1/orders");
    if (unknownOutcome(r)) {
      say("outcome unknown: reading your orders; cancel all is not sent again");
      if (r !== null) outage(r);
      return refresh();
    }
    if (r.status === 200) say(`${(r.data.cancelled || []).length} cancelled, ${(r.data.queued || []).length} queued until the batch outcome`);
    else return afterWriteError(r);
    await refresh();
  }

  async function faucet() {
    const r = await guarded("POST", "/v1/faucet");
    if (unknownOutcome(r)) {
      say("outcome unknown: reading your balance");
      if (r !== null) outage(r);
      return refresh();
    }
    if (r.status === 200) say("faucet claimed");
    else if (r.status === 409) say(refusals.order(r.data && r.data.code));
    else if (r.status === 429 && r.data && String(r.data.code).startsWith("faucet_")) say(refusedWords(r));
    else return afterWriteError(r);
    await refresh();
  }

  function signOut() {
    return s.guest ? once(closeGuest) : leave("signed out");
  }

  async function closeGuest() {
    try {
      const r = await write("DELETE", "/v1/guest");
      if (r.status !== 200) return say(refusedWords(r));
      if (s.guestAttached) return leave("guest account closed");
      stop();
      renew();
      await readMode();
      showSignIn();
      say("guest account closed");
    } catch (e) {
      unreachable();
    }
  }

  async function leave(done) {
    stop();
    const attempt = {};
    s.leaving = attempt;
    s.end();
    showBusy();
    try {
      const start = await kratos("GET", "/self-service/logout/browser", undefined, attempt);
      if (start.status !== 200 || !start.data || typeof start.data.logout_token !== "string") throw new Error("logout");
      const end = await kratos("GET", `/self-service/logout?token=${encodeURIComponent(start.data.logout_token)}`, undefined, attempt);
      if (end.status !== 204 && end.status !== 200) throw new Error("logout");
    } catch (e) {
      sayWith("sign-out failed: your session may still be active", "Try again", () => leave(done));
      renderLive();
      return;
    }
    stop();
    renew();
    showBusy();
    connection.textContent = "";
    showSignIn();
    say(done);
  }

  window.addEventListener("pagehide", abandonSignup);
  window.addEventListener("pageshow", (e) => {
    if (!e.persisted) return;
    stop();
    renew();
    showBusy();
    app.replaceChildren();
    trading = null;
    chrome(false);
    say("");
    connection.textContent = "";
    boot();
  });

  buildChrome();
  boot();
})();
