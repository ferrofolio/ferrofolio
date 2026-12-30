import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { test } from "node:test";
import vm from "node:vm";

const source = await readFile(new URL("../sw.js", import.meta.url), "utf8");

/** The worker's answer to a request, or undefined when it leaves it to the browser. */
function answer(url, { mode = "navigate", fetch }) {
  const listeners = {};
  vm.runInNewContext(source, {
    self: { addEventListener: (type, listener) => (listeners[type] = listener) },
    fetch,
    Response,
    URL,
  });
  let answered;
  listeners.fetch({
    request: { url, mode },
    respondWith: (response) => (answered = response),
  });
  return answered;
}

const page = "https://ferrofolio.example/";
const unreachable = async () => {
  throw new TypeError("Failed to fetch");
};

test("a page comes from the server", async () => {
  const fresh = new Response("<title>ferrofolio</title>");
  assert.equal(await answer(page, { fetch: async () => fresh }), fresh);
});

test("a page that cannot be loaded says that the server is out of reach", async () => {
  const response = await answer(page, { fetch: unreachable });
  assert.equal(response.status, 503);
  assert.match(response.headers.get("content-type"), /^text\/html/);
  assert.equal(response.headers.get("cache-control"), "no-store");
  assert.match(await response.text(), /Server nicht erreichbar/);
});

for (const status of [502, 503, 504, 521, 530]) {
  test(`a proxy's ${status} says that the server is out of reach`, async () => {
    const response = await answer(page, { fetch: async () => new Response("Bad gateway", { status }) });
    assert.equal(response.status, status);
    assert.match(await response.text(), /Server nicht erreichbar/);
  });
}

test("other errors are shown as they are", async () => {
  const forbidden = new Response("Forbidden", { status: 403 });
  assert.equal(await answer(page, { fetch: async () => forbidden }), forbidden);
});

test("the API is left to the browser, also when a login navigates to it", () => {
  const url = `${page}api/v1/auth/oidc/callback?code=1`;
  assert.equal(answer(url, { fetch: unreachable }), undefined);
  assert.equal(answer(`${page}api/v1/accounts`, { mode: "cors", fetch: unreachable }), undefined);
});

test("files are left to the browser", () => {
  assert.equal(answer(`${page}config.json`, { mode: "cors", fetch: unreachable }), undefined);
});

/** Whether the page shown instead reloads itself once the server gives this answer. */
async function reloads(serverAnswer) {
  const html = await (await answer(page, { fetch: unreachable })).text();
  const script = html.slice(html.indexOf("<script>") + "<script>".length, html.indexOf("</script>"));
  let poll;
  let reloaded = false;
  vm.runInNewContext(script, {
    document: { hidden: false, documentElement: { classList: { toggle() {} } } },
    fetch: serverAnswer,
    localStorage: {},
    location: { reload: () => (reloaded = true) },
    matchMedia: () => ({ matches: false }),
    setInterval: (callback) => (poll = callback),
  });
  poll();
  await new Promise(setImmediate);
  return reloaded;
}

test("the app comes back once the server does", async () => {
  assert.equal(await reloads(async () => new Response("")), true);
});

test("the app comes back when a proxy asks for a login", async () => {
  assert.equal(await reloads(async () => ({ ok: false, status: 0, type: "opaqueredirect" })), true);
});

test("the page stays while the server is out of reach", async () => {
  assert.equal(await reloads(unreachable), false);
  assert.equal(await reloads(async () => new Response("", { status: 530 })), false);
  assert.equal(await reloads(async () => new Response("", { status: 404 })), false);
});
