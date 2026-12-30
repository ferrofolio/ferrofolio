// Keeps the last build of the app on the device, so it opens without a
// connection. The server is asked first whenever it can be reached, so a kept
// build never hides a newer one. Data is kept by the app itself (offline.rs).

const SHELL = "ferrofolio-shell-";
const FILES = /href="(\/(?:ferrofolio-web-|input-|snippets\/)[^"]+)"/g;
// Without a VPN, requests to a server at home often get no answer at all.
const TIMEOUT = 3000;
const PAUSE = 10_000;
// What proxies answer in place of a server that is down; 52x and 530 are
// Cloudflare's, 404 is Traefik's.
const SERVER_DOWN = [404, 502, 503, 504, 520, 521, 522, 523, 524, 530];

let pausedUntil = 0;

async function shells() {
  return (await caches.keys()).filter((name) => name.startsWith(SHELL));
}

async function currentShell() {
  for (const name of (await shells()).reverse()) {
    const shell = await caches.open(name);
    // Written last, so a build with a page is complete.
    if (await shell.match("/")) return shell;
  }
}

async function digest(text) {
  const hash = await crypto.subtle.digest("SHA-256", new TextEncoder().encode(text));
  return Array.from(new Uint8Array(hash), (byte) => byte.toString(16).padStart(2, "0")).join("");
}

function isFile(response) {
  return response.ok && !response.headers.get("content-type")?.startsWith("text/html");
}

/** Keeps the build of this page. False if it is not a page of the app. */
async function keepBuild(page) {
  const html = await page.clone().text();
  if (!page.ok || page.redirected || !html.includes("/ferrofolio-web-")) return false;
  const name = SHELL + (await digest(html));
  const shell = await caches.open(name);
  if (!(await shell.match("/"))) {
    const files = ["/config.json", ...Array.from(html.matchAll(FILES), ([, file]) => file)];
    await Promise.all(
      files.map(async (file) => {
        const response = await fetch(new Request(file, { cache: "no-cache" }));
        if (!isFile(response)) throw new Error(`${file} could not be loaded`);
        await shell.put(file, response);
      }),
    );
    await shell.put("/", page);
  }
  for (const other of await shells()) {
    if (other !== name) await caches.delete(other);
  }
  return true;
}

async function answerInTime(request) {
  let timer;
  const timeout = new Promise((_, reject) => {
    timer = setTimeout(() => {
      pausedUntil = Date.now() + PAUSE;
      reject(new Error("no answer in time"));
    }, TIMEOUT);
  });
  try {
    return await Promise.race([fetch(request), timeout]);
  } finally {
    clearTimeout(timer);
  }
}

async function fromServer(event, path) {
  const shell = await currentShell();
  const kept = await shell?.match(path);
  if (kept && Date.now() < pausedUntil) return kept;
  let response;
  try {
    response = await (kept ? answerInTime(event.request) : fetch(event.request));
  } catch (error) {
    if (kept) return kept;
    throw error;
  }
  if (kept && SERVER_DOWN.includes(response.status)) return kept;
  if (path === "/") {
    event.waitUntil(keepBuild(response.clone()).catch(() => {}));
  } else if (path === "/config.json" && shell && isFile(response)) {
    event.waitUntil(shell.put(path, response.clone()));
  }
  return response;
}

async function fromDevice(request, path) {
  const shell = await currentShell();
  return (await shell?.match(path)) ?? fetch(request);
}

async function install() {
  const page = await fetch(new Request("/", { cache: "no-store" }));
  if (!(await keepBuild(page))) throw new Error("the app could not be loaded");
  await self.skipWaiting();
}

self.addEventListener("install", (event) => event.waitUntil(install()));
self.addEventListener("activate", (event) => event.waitUntil(self.clients.claim()));
self.addEventListener("fetch", (event) => {
  const { method, mode, url } = event.request;
  const { origin, pathname } = new URL(url);
  if (method !== "GET" || origin !== self.location.origin) return;
  if (mode === "navigate") {
    if (pathname === "/") event.respondWith(fromServer(event, pathname));
  } else if (pathname === "/config.json" || pathname.startsWith("/snippets/")) {
    event.respondWith(fromServer(event, pathname));
  } else if (/^\/(ferrofolio-web|input)-/.test(pathname)) {
    event.respondWith(fromDevice(event.request, pathname));
  }
});
