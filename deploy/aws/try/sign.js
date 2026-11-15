const MAX_SAFE = 9007199254740991n;
const KEY_FIELDS = ["account", "id", "scope", "secret"];
const HEX32 = /^[0-9a-f]{32}$/;
const HEX64 = /^[0-9a-f]{64}$/;
const DIGITS = /^(0|[1-9][0-9]*)$/;
const POSITIVE = /^[1-9][0-9]*$/;
const USDT = /^(0|[1-9][0-9]*)(?:\.([0-9]{1,2}))?$/;
const OFFSET_FLOOR_MS = 1000;
const DATE_HALF_SECOND_MS = 500;
const SLOW_SAMPLE_MS = 2000;

const encoder = new TextEncoder();

export function hex(bytes) {
  return Array.from(new Uint8Array(bytes), (b) => b.toString(16).padStart(2, "0")).join("");
}

function bytesOf(body) {
  return typeof body === "string" ? encoder.encode(body) : new Uint8Array(body);
}

function fromHex(text) {
  const out = new Uint8Array(text.length / 2);
  for (let i = 0; i < out.length; i += 1) out[i] = parseInt(text.slice(2 * i, 2 * i + 2), 16);
  return out;
}

export async function sha256Hex(body) {
  return hex(await crypto.subtle.digest("SHA-256", bytesOf(body)));
}

export async function message(generation, timestamp, nonce, method, target, body) {
  return [generation, String(timestamp), String(nonce), method, target, await sha256Hex(body)].join("\n");
}

export async function sign(secretHex, generation, timestamp, nonce, method, target, body) {
  if (!HEX64.test(secretHex)) throw new Error("secret is not 64 lower-case hex digits");
  const key = await crypto.subtle.importKey("raw", fromHex(secretHex), { name: "HMAC", hash: "SHA-256" }, false, ["sign"]);
  const text = await message(generation, timestamp, nonce, method, target, body);
  return hex(await crypto.subtle.sign("HMAC", key, encoder.encode(text)));
}

export function parseKey(text) {
  let v;
  try {
    v = JSON.parse(String(text).trim());
  } catch {
    throw new Error("the key line is not JSON: paste the line fbx-exchange key create printed");
  }
  if (v === null || typeof v !== "object" || Array.isArray(v)) throw new Error("the key line must have the keys account, id, scope and secret");
  const keys = Object.keys(v).sort();
  if (keys.length !== KEY_FIELDS.length || keys.some((k, i) => k !== KEY_FIELDS[i])) {
    throw new Error("the key line must have the keys account, id, scope and secret, and no others");
  }
  if (typeof v.account !== "string" || !HEX32.test(v.account)) throw new Error("account is not 32 lower-case hex digits");
  if (typeof v.id !== "string" || !HEX32.test(v.id)) throw new Error("id is not 32 lower-case hex digits");
  if (v.scope !== "trade" && v.scope !== "read") throw new Error("scope is not trade or read");
  if (typeof v.secret !== "string" || !HEX64.test(v.secret)) throw new Error("secret is not 64 lower-case hex digits");
  return { account: v.account, id: v.id, scope: v.scope, secret: v.secret };
}

function safe(n, what) {
  if (n < 1n || n > MAX_SAFE) throw new Error(`${what} is not from 1 to 2^53 - 1`);
  return Number(n);
}

export function priceTicks(text, unit) {
  const t = String(text);
  if (unit === "ticks") {
    if (!POSITIVE.test(t)) throw new Error("price in ticks is a whole number, 1 or more");
    return safe(BigInt(t), "price in ticks");
  }
  if (unit === "usdt") {
    const m = USDT.exec(t);
    if (!m) throw new Error("price in USDT has at most two decimals, like 105000.25");
    return safe(BigInt(m[1]) * 100n + BigInt((m[2] || "").padEnd(2, "0")), "price in ticks");
  }
  throw new Error("price unit is usdt or ticks");
}

export function wholeLots(text) {
  const t = String(text);
  if (!POSITIVE.test(t)) throw new Error("lots is a whole number, 1 or more");
  return safe(BigInt(t), "lots");
}

export function nextNonce(last, nowMs) {
  return Math.max(last + 1, Math.floor(nowMs) * 1000);
}

export function clockOffset(dateHeader, sentMs, receivedMs) {
  if (receivedMs - sentMs > SLOW_SAMPLE_MS) return null;
  const at = Date.parse(dateHeader);
  if (Number.isNaN(at)) return null;
  const raw = at + DATE_HALF_SECOND_MS - Math.round((sentMs + receivedMs) / 2);
  return Math.abs(raw) > OFFSET_FLOOR_MS ? raw : 0;
}

export function nextSealIn(nowMs, intervalMs) {
  return intervalMs - (nowMs % intervalMs);
}

export function orderTarget(id) {
  const t = String(id);
  if (!DIGITS.test(t) || BigInt(t) > MAX_SAFE) throw new Error("the order id is a whole number from 0 to 2^53 - 1");
  return `/v1/orders/${t}`;
}

export function historyTarget(gen, seq, limit) {
  if (!HEX32.test(String(gen))) throw new Error("from_gen is 32 lower-case hex digits");
  if (!DIGITS.test(String(seq))) throw new Error("from_seq is a whole number");
  if (!POSITIVE.test(String(limit))) throw new Error("limit is a whole number, 1 or more");
  return `/v1/history?from_gen=${gen}&from_seq=${seq}&limit=${limit}`;
}
