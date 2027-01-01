// Keeps the last build of the app on the device, so it opens without a
// connection. The server is asked first whenever it can be reached, so a kept
// build never hides a newer one. Data is kept by the app itself (offline.rs).

const SHELL = "ferrofolio-shell-";
const ASKED = "x-asked-at";
const FILES = /href="(\/(?:ferrofolio-web-|input-|snippets\/)[^"]+)"/g;
// Without a VPN, requests to a server at home often get no answer at all.
const TIMEOUT = 3000;
const PAUSE = 10_000;
const FILE_TIMEOUT = 60_000;
// What proxies answer in place of a server that is down; 52x and 530 are
// Cloudflare's, 404 is Traefik's.
const SERVER_DOWN = [404, 502, 503, 504, 520, 521, 522, 523, 524, 530];

let pausedUntil = 0;
// The kept build a page came from. Its files stay readable through it after a
// newer build has replaced it, and snippets keep their names across builds.
const pageShells = new Map();

async function shells() {
  return (await caches.keys()).filter((name) => name.startsWith(SHELL));
}

async function currentShell() {
  try {
    for (const name of (await shells()).reverse()) {
      const shell = await caches.open(name);
      // Written last, so a build with a page is complete.
      if (await shell.match("/")) return shell;
    }
  } catch (error) {
    console.warn("kept app not readable", error);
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
async function keepBuild(page, asked) {
  const html = await page.text();
  if (!page.ok || page.redirected || !html.includes("/ferrofolio-web-")) return false;
  // One at a time, since each deletes the others. A new version of this worker
  // installs while the old one still runs, so the lock is for all of them.
  return navigator.locks.request(SHELL, () => writeBuild(html, page.headers, asked));
}

/** Whether the kept build was asked for after this time. */
async function isNewer(shell, asked) {
  const kept = Number((await shell?.match("/"))?.headers.get(ASKED));
  // In the future only if the clock was wrong.
  return kept > asked && kept <= Date.now();
}

async function writeBuild(html, pageHeaders, asked) {
  if (await isNewer(await currentShell(), asked)) return true;
  const name = SHELL + (await digest(html));
  const shell = await caches.open(name);
  if (!(await shell.match("/"))) {
    const files = ["/config.json", ...Array.from(html.matchAll(FILES), ([, file]) => file)];
    await Promise.all(
      files.map(async (file) => {
        const response = await fetch(new Request(file, { cache: "no-cache", signal: AbortSignal.timeout?.(FILE_TIMEOUT) }));
        if (!isFile(response)) throw new Error(`${file} could not be loaded`);
        await shell.put(file, response);
      }),
    );
  }
  const headers = new Headers(pageHeaders);
  headers.set(ASKED, asked);
  // Not the page itself, whose address can hold an invitation.
  await shell.put("/", new Response(html, { headers }));
  for (const other of await shells()) {
    if (other !== name) await caches.delete(other);
  }
  return true;
}

async function inTime(answer) {
  let timer;
  const timeout = new Promise((_, reject) => {
    timer = setTimeout(() => {
      pausedUntil = Date.now() + PAUSE;
      reject(new Error("no answer in time"));
    }, TIMEOUT);
  });
  try {
    return await Promise.race([answer, timeout]);
  } finally {
    clearTimeout(timer);
  }
}

async function openPage(event) {
  const shell = await currentShell();
  const kept = await shell?.match("/");
  const asked = Date.now();
  const answer = fetch(event.request);
  // Also when it comes too late for this start.
  event.waitUntil(answer.then((response) => keepBuild(response.clone(), asked)).catch(() => {}));
  if (!kept) return answer;
  try {
    const response = await inTime(answer);
    if (!SERVER_DOWN.includes(response.status)) return response;
  } catch {}
  pageShells.set(event.resultingClientId, shell);
  return kept;
}

async function openSettings(event) {
  const shell = await currentShell();
  const kept = await shell?.match("/config.json");
  if (!kept) return fetch(event.request);
  if (Date.now() < pausedUntil) return kept;
  try {
    const response = await inTime(fetch(event.request));
    if (SERVER_DOWN.includes(response.status)) return kept;
    if (isFile(response)) event.waitUntil(shell.put("/config.json", response.clone()));
    return response;
  } catch {
    return kept;
  }
}

async function openSnippet({ request, clientId }, path) {
  return (await pageShells.get(clientId)?.match(path)) ?? fetch(request);
}

async function fromDevice(event, path) {
  const shell = pageShells.get(event.clientId) ?? (await currentShell());
  return (await shell?.match(path)) ?? fetch(event.request);
}

async function install() {
  const asked = Date.now();
  const page = await fetch(new Request("/", { cache: "no-store" }));
  if (!(await keepBuild(page, asked))) throw new Error("the app could not be loaded");
  await self.skipWaiting();
}

self.addEventListener("install", (event) => event.waitUntil(install()));
self.addEventListener("activate", (event) => event.waitUntil(self.clients.claim()));
self.addEventListener("fetch", (event) => {
  const { method, mode, url } = event.request;
  const { origin, pathname } = new URL(url);
  if (method !== "GET" || origin !== self.location.origin) return;
  if (mode === "navigate") {
    if (pathname === "/") event.respondWith(openPage(event));
  } else if (pathname === "/config.json") {
    event.respondWith(openSettings(event));
  } else if (pathname.startsWith("/snippets/")) {
    event.respondWith(openSnippet(event, pathname));
  } else if (/^\/(ferrofolio-web|input)-/.test(pathname)) {
    event.respondWith(fromDevice(event, pathname));
  }
});
