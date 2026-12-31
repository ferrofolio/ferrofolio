// Takes the README screenshots in docs/images from a running demo.
//
//   # Backend on :8080. Demo mode wipes and reseeds its database, so give it
//   # a throwaway data directory, never one with real data.
//   FERROFOLIO_DEMO=true FERROFOLIO_DEMO_RESET=off FERROFOLIO_DATA_DIR=$(mktemp -d) \
//     FERROFOLIO_CORS_ORIGINS=http://localhost:3000 cargo run -p ferrofolio-server
//   (cd web && trunk serve)   # web UI on :3000
//   npm install --no-save playwright && npx playwright install chromium
//   node scripts/screenshots.mjs [http://localhost:3000]
//
// Needs ImageMagick (`magick` or `convert`) to turn the PNGs into WebP.
import { chromium } from "playwright";
import { execFileSync } from "node:child_process";
import { mkdtempSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";

const base = process.argv[2] ?? "http://localhost:3000";
const out = fileURLToPath(new URL("../docs/images/", import.meta.url));
const tmp = mkdtempSync(join(tmpdir(), "ferrofolio-shots-"));
const desktop = { viewport: { width: 1280, height: 820 }, deviceScaleFactor: 2, locale: "en-US" };

async function login(page) {
  await page.goto(base);
  await page.fill('input[autocomplete="username webauthn"]', "demo");
  await page.fill('input[autocomplete="current-password"]', "ferrofolio-demo");
  await page.keyboard.press("Enter");
  await page.waitForSelector("header");
}

async function shot(page, name, hash) {
  if (hash) await page.evaluate((h) => (location.hash = h), hash);
  await page.waitForTimeout(1500);
  // Hide the demo banner: the screenshots should look like a normal install.
  await page.evaluate(() => {
    for (const el of document.querySelectorAll("div")) {
      if (el.children.length === 0 && /demo with sample data/i.test(el.textContent)) el.style.display = "none";
    }
  });
  await page.screenshot({ path: join(tmp, `${name}.png`) });
}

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
    await page.getByText("iShares Core MSCI World", { exact: true }).first().click();
    // Held in two depots: unfolded, the row lists the position in each.
    await page.getByRole("button", { name: "Main broker", exact: true }).last().click();
    await shot(page, "position");
  }
  await ctx.close();
}
const phone = await browser.newContext({
  viewport: { width: 390, height: 844 },
  deviceScaleFactor: 2,
  isMobile: true,
  hasTouch: true,
  locale: "en-US",
});
const page = await phone.newPage();
await login(page);
await shot(page, "mobile", "#/");
await browser.close();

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
