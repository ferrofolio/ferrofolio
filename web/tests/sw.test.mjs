import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { test } from "node:test";
import { setTimeout } from "node:timers/promises";
import vm from "node:vm";

const source = await readFile(new URL("../sw.js", import.meta.url), "utf8");
const origin = "https://ferrofolio.example";

/** The parts of the Cache API that the worker uses. */
function cacheStorage() {
  const stores = new Map();
  const key = (request) => new URL(request.url ?? request, origin).href;
  return {
    keys: async () => [...stores.keys()],
    delete: async (name) => stores.delete(name),
    open: async (name) => {
      if (!stores.has(name)) stores.set(name, new Map());
      const entries = stores.get(name);
      return {
        match: async (request) => entries.get(key(request))?.clone(),
        put: async (request, response) => void entries.set(key(request), response),
      };
    },
  };
}

/** The part of the Web Locks API that the worker uses. */
function lockManager() {
  let last = Promise.resolve();
  return {
    request: (_name, run) => {
      const result = last.then(run);
      last = result.catch(() => {});
      return result;
    },
  };
}

const text = (body, type) => new Response(body, { headers: { "content-type": type } });

function build(id) {
  const files = {
    "/": text(
      `<link rel="stylesheet" href="/input-${id}.css"/><link href="/ferrofolio-web-${id}.js"/><link href="/snippets/a/inline0.js"/>`,
      "text/html",
    ),
    "/config.json": text(`{"build":"${id}"}`, "application/json"),
    [`/input-${id}.css`]: text(`css ${id}`, "text/css"),
    [`/ferrofolio-web-${id}.js`]: text(`js ${id}`, "text/javascript"),
    "/snippets/a/inline0.js": text(`snippet ${id}`, "text/javascript"),
  };
  return async (request) => {
    const file = files[new URL(request.url ?? request, origin).pathname];
    return file ? file.clone() : new Response("", { status: 404 });
  };
}

const unreachable = async () => {
  throw new TypeError("Failed to fetch");
};

/** A worker whose server can be swapped through `server.fetch`. */
function worker(fetch, { caches, locks } = { caches: cacheStorage(), locks: lockManager() }) {
  const server = { fetch, requests: 0, hangs: false };
  const listeners = {};
  const timers = [];
  vm.runInNewContext(source, {
    self: {
      addEventListener: (type, listener) => (listeners[type] = listener),
      skipWaiting() {},
      clients: { claim: async () => {} },
      location: { origin },
    },
    caches,
    crypto,
    navigator: { locks },
    Headers,
    AbortSignal,
    TextEncoder,
    fetch: (request) => {
      server.requests += 1;
      return server.fetch(request);
    },
    setTimeout: (callback) => timers.push(callback) - 1,
    clearTimeout: (id) => delete timers[id],
    Request: class {
      constructor(url) {
        this.url = new URL(url, origin).href;
      }
    },
    Response,
    URL,
  });
  let page = 0;
  const run = async (type, event) => {
    const pending = [];
    let answered;
    listeners[type]({
      ...event,
      waitUntil: (promise) => pending.push(promise),
      respondWith: (response) => (answered = response),
    });
    const response = await answered;
    if (!server.hangs) await Promise.all(pending);
    return response;
  };
  return {
    server,
    caches,
    storage: { caches, locks },
    timeOut: () => timers.splice(0).forEach((callback) => callback()),
    install: () => run("install", {}),
    get: (path, mode = "cors") =>
      run("fetch", { request: { url: new URL(path, origin).href, mode, method: "GET" }, clientId: `page-${page}` }),
    open: (path = "/") =>
      run("fetch", {
        request: { url: new URL(path, origin).href, mode: "navigate", method: "GET" },
        resultingClientId: `page-${++page}`,
      }),
  };
}

const read = async (response) => (await response).text();

test("the app opens without a connection once it is installed", async () => {
  const w = worker(build("1a"));
  await w.install();
  w.server.fetch = unreachable;
  assert.match(await read(w.open()), /ferrofolio-web-1a/);
  assert.equal(await read(w.get("/ferrofolio-web-1a.js")), "js 1a");
  assert.equal(await read(w.get("/input-1a.css")), "css 1a");
  assert.equal(await read(w.get("/snippets/a/inline0.js")), "snippet 1a");
  assert.equal(await read(w.get("/config.json")), '{"build":"1a"}');
});

test("a new build is used as soon as the server has it", async () => {
  const w = worker(build("1a"));
  await w.install();
  w.server.fetch = build("2b");
  assert.match(await read(w.open()), /ferrofolio-web-2b/);
  w.server.fetch = unreachable;
  assert.match(await read(w.open()), /ferrofolio-web-2b/);
  assert.equal(await read(w.get("/snippets/a/inline0.js")), "snippet 2b");
  assert.equal((await w.caches.keys()).length, 1);
});

test("a build that could not be loaded completely does not replace the last one", async () => {
  const w = worker(build("1a"));
  await w.install();
  const next = build("2b");
  w.server.fetch = (request) => (/\.css$/.test(request.url) ? unreachable() : next(request));
  await w.open();
  w.server.fetch = unreachable;
  assert.match(await read(w.open()), /ferrofolio-web-1a/);
  assert.equal(await read(w.get("/snippets/a/inline0.js")), "snippet 1a");
});

test("a page sent in place of a file is not kept as that file", async () => {
  const w = worker(build("1a"));
  await w.install();
  const next = build("2b");
  w.server.fetch = (request) => (/\.css$/.test(request.url) ? next("/") : next(request));
  await w.open();
  w.server.fetch = unreachable;
  assert.match(await read(w.open()), /ferrofolio-web-1a/);
});

test("a login page of a proxy is shown but not kept", async () => {
  const w = worker(build("1a"));
  await w.install();
  w.server.fetch = async () => text("<title>Sign in</title>", "text/html");
  assert.match(await read(w.open()), /Sign in/);
  w.server.fetch = unreachable;
  assert.match(await read(w.open()), /ferrofolio-web-1a/);
});

test("nothing is installed from a login page", async () => {
  const w = worker(async () => text("<title>Sign in</title>", "text/html"));
  await assert.rejects(w.install());
});

for (const status of [404, 502, 530]) {
  test(`a proxy's ${status} opens the kept app`, async () => {
    const w = worker(build("1a"));
    await w.install();
    w.server.fetch = async () => new Response("down", { status });
    assert.match(await read(w.open()), /ferrofolio-web-1a/);
  });
}

test("a server that does not answer is given up on, once for the whole start", async () => {
  const w = worker(build("1a"));
  await w.install();
  w.server.fetch = () => new Promise(() => {});
  w.server.hangs = true;
  w.server.requests = 0;
  const opened = w.open();
  await new Promise(setImmediate);
  w.timeOut();
  assert.match(await read(opened), /ferrofolio-web-1a/);
  assert.equal(await read(w.get("/config.json")), '{"build":"1a"}');
  assert.equal(w.server.requests, 1);
});

test("a page asks the server again although it did not answer before", async () => {
  const w = worker(build("1a"));
  await w.install();
  w.server.fetch = () => new Promise(() => {});
  w.server.hangs = true;
  const opened = w.open();
  await new Promise(setImmediate);
  w.timeOut();
  await opened;
  w.server.fetch = build("2b");
  assert.match(await read(w.open()), /ferrofolio-web-2b/);
});

test("a build that arrives too late is kept for the next start", async () => {
  const w = worker(build("1a"));
  await w.install();
  w.server.hangs = true;
  let arrive;
  const late = build("2b");
  w.server.fetch = (request) =>
    request.mode === "navigate" ? new Promise((resolve) => (arrive = async () => resolve(await late("/")))) : late(request);
  const opened = w.open();
  await new Promise(setImmediate);
  w.timeOut();
  await new Promise(setImmediate);
  assert.match(await read(opened), /ferrofolio-web-1a/);
  await arrive();
  await setTimeout(20);
  w.server.fetch = unreachable;
  assert.match(await read(w.open()), /ferrofolio-web-2b/);
});

test("a page and its snippets come from the same build", async () => {
  const w = worker(build("1a"));
  await w.install();
  w.server.fetch = async () => new Response("down", { status: 502 });
  assert.match(await read(w.open()), /ferrofolio-web-1a/);
  w.server.fetch = build("2b");
  assert.equal(await read(w.get("/snippets/a/inline0.js")), "snippet 1a");
  assert.match(await read(w.open()), /ferrofolio-web-2b/);
  assert.equal(await read(w.get("/snippets/a/inline0.js")), "snippet 2b");
});

test("the app opens from the server when the browser refuses its storage", async () => {
  const w = worker(build("1a"));
  await w.install();
  w.caches.keys = unreachable;
  assert.match(await read(w.open()), /ferrofolio-web-1a/);
});

test("the address of the page, which can hold an invitation, is not kept", async () => {
  const w = worker(async (request) => {
    const response = await build("1a")(request);
    Object.defineProperty(response, "url", { value: `${origin}/?invitation=secret` });
    response.clone = () => response;
    return response;
  });
  await w.open("/?invitation=secret");
  const [name] = await w.caches.keys();
  assert.equal((await (await w.caches.open(name)).match("/")).url, "");
});

test("a server that answered in time is asked again", async () => {
  const w = worker(build("1a"));
  await w.install();
  await w.open();
  w.timeOut();
  w.server.fetch = build("2b");
  assert.match(await read(w.open()), /ferrofolio-web-2b/);
});

test("a build that the browser has deleted is kept again", async () => {
  const w = worker(build("1a"));
  await w.install();
  for (const name of await w.caches.keys()) await w.caches.delete(name);
  await w.open();
  w.server.fetch = unreachable;
  assert.match(await read(w.open()), /ferrofolio-web-1a/);
});

test("changed settings are kept without a new build", async () => {
  const w = worker(build("1a"));
  await w.install();
  w.server.fetch = async () => text('{"changed":true}', "application/json");
  await w.get("/config.json");
  w.server.fetch = async () => text("<title>Sign in</title>", "text/html");
  await w.get("/config.json");
  w.server.fetch = unreachable;
  assert.equal(await read(w.get("/config.json")), '{"changed":true}');
});

test("the API and the check for updates are left to the browser", async () => {
  const w = worker(build("1a"));
  await w.install();
  assert.equal(await w.open("/api/v1/auth/oidc/callback?code=1"), undefined);
  assert.equal(await w.get("/api/v1/portfolios"), undefined);
  assert.equal(await w.get("https://api.example/config.json"), undefined);
  assert.equal(await w.get("/"), undefined);
});

test("data that the app keeps is not touched", async () => {
  const w = worker(build("1a"));
  await (await w.caches.open("ferrofolio-data")).put("/api/v1/portfolios", new Response("[]"));
  await w.install();
  w.server.fetch = build("2b");
  await w.open();
  assert.ok((await w.caches.keys()).includes("ferrofolio-data"));
});

test("a page opened from the device starts although a newer build has replaced it", async () => {
  const w = worker(build("1a"));
  await w.install();
  w.server.hangs = true;
  let arrive;
  const late = build("2b");
  w.server.fetch = (request) =>
    request.mode === "navigate" ? new Promise((resolve) => (arrive = async () => resolve(await late("/")))) : late(request);
  const opened = w.open();
  await new Promise(setImmediate);
  w.timeOut();
  assert.match(await read(opened), /ferrofolio-web-1a/);
  await arrive();
  await setTimeout(20);
  assert.equal(await read(w.get("/ferrofolio-web-1a.js")), "js 1a");
  assert.equal(await read(w.get("/input-1a.css")), "css 1a");
});

test("two workers do not delete each other's build", async () => {
  const one = worker(build("1a"));
  const other = worker(build("2b"), one.storage);
  const { keys } = one.caches;
  one.caches.keys = () => setTimeout(5).then(keys);
  await Promise.all([one.install(), other.install()]);
  one.server.fetch = unreachable;
  assert.match(await read(one.open()), /ferrofolio-web-/);
});

test("an answer to an older request does not replace a newer build", async () => {
  const old = worker(build("1a"));
  await old.install();
  await setTimeout(5);
  let arrive;
  const before = build("2b");
  old.server.fetch = (request) =>
    request.mode === "navigate" ? new Promise((resolve) => (arrive = async () => resolve(await before("/")))) : before(request);
  const opened = old.open();
  await setTimeout(5);
  const next = worker(build("3c"), old.storage);
  await next.install();
  await arrive();
  await opened;
  next.server.fetch = unreachable;
  assert.match(await read(next.open()), /ferrofolio-web-3c/);
});
