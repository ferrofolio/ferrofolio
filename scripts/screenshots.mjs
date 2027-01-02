// Takes the README screenshots in docs/images from a normal install.
//
//   # A new, empty install in a throwaway directory. The script creates the
//   # first account and fills it, so never point it at one that is in use.
//   mkdir /tmp/ferrofolio-shots && cp docker-compose.example.yml /tmp/ferrofolio-shots/docker-compose.yml
//   cd /tmp/ferrofolio-shots
//   sed -i -e '/PUBLIC_URL:\|CORS_ORIGINS:/s|https://finanzen.example.org|http://localhost:3000|' \
//     -e '/API_URL:/s|https://finanzen.example.org|http://localhost:8080|' docker-compose.yml
//   sed -i -e '/QUOTES_PROVIDERS:/s|boerse_frankfurt,yahoo|yahoo|' \
//     -e '/QUOTES_PROVIDERS:/a\      FERROFOLIO_QUOTES_YAHOO_URL: http://host.docker.internal:8090' \
//     -e '/^  backend:/a\    extra_hosts: ["host.docker.internal:host-gateway"]' docker-compose.yml
//   # The pictures show the current main, not the last release.
//   sed -i -e '/image: ghcr.io\/ferrofolio\//s|:latest$|:edge|' docker-compose.yml
//   mkdir secrets && openssl rand -base64 48 > secrets/master_key.txt
//   docker compose up -d
//
//   # Back in the repository:
//   npm install --no-save playwright && npx playwright install chromium
//   node scripts/screenshots.mjs [http://localhost:3000] [http://localhost:8080]
//
//   cd /tmp/ferrofolio-shots && docker compose down -v
//
// The household, its securities and their prices are all made up. The script
// serves the prices on port 8090 in Yahoo's format, so the pictures do not
// depend on the market or on the price providers. Needs ImageMagick (`magick` or `convert`) for the WebP files.
import { chromium } from "playwright";
import { execFileSync } from "node:child_process";
import { mkdtempSync } from "node:fs";
import { createServer } from "node:http";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";

const web = process.argv[2] ?? "http://localhost:3000";
const api = `${process.argv[3] ?? "http://localhost:8080"}/api/v1`;
const out = fileURLToPath(new URL("../docs/images/", import.meta.url));
const tmp = mkdtempSync(join(tmpdir(), "ferrofolio-shots-"));

const user = { username: "admin", password: crypto.randomUUID() };
let token;

async function call(method, path, body) {
  const res = await fetch(`${api}/${path}`, {
    method,
    headers: { "content-type": "application/json", ...(token && { authorization: `Bearer ${token}` }) },
    body: body && JSON.stringify(body),
  });
  const text = await res.text();
  if (!res.ok) throw new Error(`${method} ${path}: ${res.status} ${text}`);
  return text ? JSON.parse(text) : null;
}
const post = (path, body) => call("POST", path, body);

const iso = (date) => date.toISOString().slice(0, 10);
const now = new Date();
const daysAgo = (n) => iso(new Date(Date.UTC(now.getUTCFullYear(), now.getUTCMonth(), now.getUTCDate() - n)));
// Day 28 at most, so every month has it.
const monthsAgo = (n, day = Math.min(now.getUTCDate(), 28)) =>
  iso(new Date(Date.UTC(now.getUTCFullYear(), now.getUTCMonth() - n, day)));

async function seed() {
  const system = await call("GET", "system");
  if (system.demo) throw new Error("this is a demo server; the screenshots need a normal install");
  if (!system.setup) throw new Error("this server already has accounts; use a new, empty install");
  token = (await post("auth/signup", user)).token;

  const base = `portfolios/${(await post("portfolios", { name: "Household" })).id}`;
  const account = async (body) => (await post(`${base}/accounts`, body)).id;
  const balance = (id, as_of, amount) =>
    post(`${base}/accounts/${id}/balances`, { as_of, amount: amount.toFixed(2) });

  const checking = await account({ name: "Checking account", kind: "checking", institution: "Example Bank" });
  const savings = await account({
    name: "Savings account",
    kind: "savings",
    institution: "Example Direct",
    interest: { rate: "2.25", interval: "monthly" },
  });
  const deposit = await account({ name: "Fixed deposit", kind: "fixed_term", institution: "Example Direct" });
  const card = await account({ name: "Credit card", kind: "credit_card", institution: "Example Bank" });
  const cash = await account({ name: "Cash", kind: "cash" });
  const broker = await account({ name: "Online broker", kind: "brokerage", institution: "Example Broker" });
  const bank = await account({ name: "House bank", kind: "brokerage", institution: "Example Bank" });

  // A year of weekly balances: pay comes in every fourth week and is spent.
  for (let week = 53; week >= 0; week--) {
    const day = daysAgo(week * 7);
    const sincePay = (53 - week) % 4;
    await balance(checking, day, 3460.35 - sincePay * 415.2 + ((week * 37) % 11) * 14.3);
    await balance(card, day, -(96.4 + sincePay * 121.75 + ((week * 53) % 7) * 11.9));
    if (sincePay === 0) await balance(savings, day, 11_850 + ((53 - week) / 4) * 465 + ((week * 29) % 5) * 22.5);
  }
  await balance(deposit, daysAgo(371), 8000);
  await balance(cash, daysAgo(371), 240);
  await balance(cash, daysAgo(0), 165);

  const goal = (name, priority, target, account_ids) =>
    post(`${base}/savings-goals`, { name, priority, target: { amount: target, currency: "EUR" }, account_ids });
  await goal("Emergency fund", 1, "12000", [savings]);
  await goal("Tax payment", 1, "1200", [checking]);
  await goal("Summer holiday", 2, "4500", [savings, checking]);
  await goal("New kitchen", 2, "15000", [deposit, savings]);

  const holding = async (depot, symbol) => {
    const { name, asset_class } = securities[symbol];
    return (await post(`${base}/accounts/${depot}/holdings`, { name, symbol, asset_class, quantity: "0" })).id;
  };
  const positions = {
    world: await holding(broker, "WRLD"),
    emerging: await holding(broker, "EMRG"),
    energy: await holding(broker, "LRKF"),
    software: await holding(broker, "ALDR"),
    coin: await holding(broker, "EXC-EUR"),
    bankWorld: await holding(bank, "WRLD"),
    insurance: await holding(bank, "HBRL"),
  };

  // Every trade is at the close of its day, so the returns are plausible.
  const closes = {};
  for (const [name, id] of Object.entries(positions)) closes[name] = await quotes(`${base}/holdings/${id}/history`, name);
  const trade = (name, day, body) => {
    const close = closes[name].findLast((p) => p.day <= day) ?? closes[name][0];
    const { amount, ...rest } = body;
    const quantity = amount ? (amount / close.value).toFixed(4) : body.quantity;
    return post(`${base}/holdings/${positions[name]}/transactions`, {
      ...rest,
      day,
      quantity,
      price: Number(close.value).toFixed(2),
    });
  };
  const buy = (name, day, body) => trade(name, day, { kind: "buy", ...body });
  const dividend = (name, day, amount, taxes) =>
    post(`${base}/holdings/${positions[name]}/transactions`, { kind: "dividend", day, amount, taxes });

  await buy("world", monthsAgo(12), { quantity: "95", fees: "1" });
  await buy("bankWorld", monthsAgo(11), { quantity: "45", fees: "9.90" });
  await buy("energy", monthsAgo(10), { quantity: "18", fees: "1" });
  await buy("emerging", monthsAgo(9), { quantity: "110", fees: "1" });
  await buy("insurance", monthsAgo(9), { quantity: "6", fees: "9.90" });
  await buy("software", monthsAgo(8), { quantity: "9", fees: "1" });
  await buy("coin", monthsAgo(7), { quantity: "0.05", fees: "1" });
  await buy("coin", monthsAgo(3), { quantity: "0.02", fees: "1" });
  await dividend("energy", monthsAgo(8), "93.60", "24.69");
  await dividend("insurance", monthsAgo(7), "120.00", "31.65");
  await dividend("software", monthsAgo(4), "7.10", "1.87");
  await trade("software", monthsAgo(2), { kind: "sell", quantity: "2", fees: "1" });
  for (let month = 11; month >= 1; month--) {
    await buy("world", monthsAgo(month, 3), { amount: 350 });
    if (month <= 8) await buy("emerging", monthsAgo(month, 15), { amount: 120 });
  }

  const plan = (account_id, holding_id, amount, day_of_month) =>
    post(`${base}/savings-plans`, { account_id, holding_id, amount, interval: "monthly", day_of_month });
  await plan(broker, positions.world, "350", 3);
  await plan(broker, positions.emerging, "120", 15);
  await plan(bank, positions.bankWorld, "75", 5);
}

// Quotes are fetched in the background once a position exists.
async function quotes(path, name) {
  for (let i = 0; i < 60; i++) {
    const history = await call("GET", path);
    if (history.source === "quotes" && history.points.length > 200) return history.points;
    await new Promise((resolve) => setTimeout(resolve, 1000));
  }
  throw new Error(`no price history for ${name}; can the backend reach this script on port 8090?`);
}

const securities = {
  WRLD: { name: "Global Equity ETF", asset_class: "etf", from: 104, to: 121, swing: 0.007 },
  EMRG: { name: "Emerging Markets ETF", asset_class: "etf", from: 36, to: 40.5, swing: 0.009 },
  LRKF: { name: "Larkfield Energy", asset_class: "stock", from: 172, to: 191, swing: 0.014 },
  ALDR: { name: "Alder Software", asset_class: "stock", from: 405, to: 452, swing: 0.013 },
  HBRL: { name: "Harbourline Insurance", asset_class: "stock", from: 468, to: 455, swing: 0.01 },
  "EXC-EUR": { name: "Examplecoin", asset_class: "crypto", from: 58_000, to: 66_000, swing: 0.024 },
};

// Two years of daily closes: a random walk with a fixed seed, bent to pass `from`
// a year ago and end at `to`.
for (const [index, security] of Object.values(securities).entries()) {
  let state = 7919 * (index + 1);
  const random = () => {
    state = (state * 48_271) % 2_147_483_647;
    return state / 2_147_483_647;
  };
  const days = 730;
  const walk = [0];
  for (let i = 1; i <= days; i++) walk.push(walk[i - 1] + (random() + random() + random() - 1.5) * 2 * security.swing);
  const from = Math.log(security.from) - walk[days / 2];
  const drift = (Math.log(security.to) - walk[days] - from) / (days / 2);
  security.closes = walk
    .map((step, i) => ({
      time: Date.UTC(now.getUTCFullYear(), now.getUTCMonth(), now.getUTCDate() - days + i) / 1000,
      close: Number(Math.exp(from + step + drift * (i - days / 2)).toFixed(2)),
    }))
    .filter(({ time }) => security.asset_class === "crypto" || new Date(time * 1000).getUTCDay() % 6 !== 0);
}

const prices = createServer((req, res) => {
  const url = new URL(req.url, "http://localhost");
  const symbol = decodeURIComponent(url.pathname.split("/").pop());
  const closes = securities[symbol]?.closes;
  if (!closes) return res.writeHead(404).end();
  const from = Number(url.searchParams.get("period1") ?? closes.at(-5).time);
  const bars = closes.filter(({ time }) => time >= from);
  const result = {
    meta: { currency: "EUR", symbol, regularMarketPrice: closes.at(-1).close, regularMarketTime: closes.at(-1).time },
    timestamp: bars.map(({ time }) => time),
    indicators: { quote: [{ close: bars.map(({ close }) => close) }] },
  };
  res.writeHead(200, { "content-type": "application/json" }).end(JSON.stringify({ chart: { result: [result] } }));
}).listen(8090);

const desktop = { viewport: { width: 1280, height: 820 }, deviceScaleFactor: 2, locale: "en-US" };

async function login(page) {
  await page.goto(web);
  await page.fill('input[autocomplete="username webauthn"]', user.username);
  await page.fill('input[autocomplete="current-password"]', user.password);
  await page.keyboard.press("Enter");
  await page.waitForSelector("header");
}

async function shot(page, name, hash) {
  if (hash) await page.evaluate((h) => (location.hash = h), hash);
  await page.waitForTimeout(1500);
  await page.screenshot({ path: join(tmp, `${name}.png`) });
}

await seed();
const browser = await chromium.launch();
for (const colorScheme of ["light", "dark"]) {
  const ctx = await browser.newContext({ ...desktop, colorScheme });
  const page = await ctx.newPage();
  await login(page);
  await shot(page, `overview-${colorScheme}`, "#/");
  if (colorScheme === "light") {
    await shot(page, "depot", "#/investments");
    await shot(page, "savings-goals", "#/accounts/goals");
    await page.evaluate(() => (location.hash = "#/investments"));
    await page.getByText("Global Equity ETF", { exact: true }).first().click();
    // Held in two depots: unfolded, the row lists the position in each.
    await page.getByRole("button", { name: "Online broker", exact: true }).last().click();
    await shot(page, "position");
  }
  await ctx.close();
}
const phone = await browser.newContext({
  viewport: { width: 390, height: 844 },
  deviceScaleFactor: 2,
  locale: "en-US",
  isMobile: true,
  hasTouch: true,
});
const page = await phone.newPage();
await login(page);
await shot(page, "mobile", "#/");
await browser.close();
prices.close();

const magick = ["magick", "convert"].find((cmd) => {
  try {
    execFileSync(cmd, ["-version"], { stdio: "ignore" });
    return true;
  } catch {
    return false;
  }
});
if (!magick) throw new Error(`ImageMagick not found; the PNGs are in ${tmp}`);
for (const name of ["overview-light", "overview-dark", "depot", "position", "savings-goals", "mobile"]) {
  const resize = name === "mobile" ? [] : ["-resize", "1600x"];
  execFileSync(magick, [join(tmp, `${name}.png`), ...resize, "-quality", "85", join(out, `${name}.webp`)]);
  console.log(`docs/images/${name}.webp`);
}
