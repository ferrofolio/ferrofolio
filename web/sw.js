// Stores nothing on purpose: neither financial data nor an old version of the
// app can then come from a cache.

const OUT_OF_REACH = `<!doctype html>
<html lang="de">
  <head>
    <meta charset="utf-8" />
    <meta name="viewport" content="width=device-width, initial-scale=1" />
    <meta name="color-scheme" content="light dark" />
    <title>ferrofolio</title>
    <style>
      :root { --page: #fff; --text: #0a0a0a; --muted: #737373; color-scheme: light; }
      :root.dark { --page: #0a0a0a; --text: #fafafa; --muted: #a1a1a1; color-scheme: dark; }
      body { margin: 0; min-height: 100dvh; display: grid; place-items: center; background: var(--page); color: var(--text); font: 1rem/1.5 system-ui, sans-serif; }
      main { max-width: 24rem; padding: 1.5rem; }
      h1 { margin: 0 0 0.5rem; font-size: 1.125rem; }
      p { margin: 0 0 1.5rem; color: var(--muted); }
      button { min-height: 2.75rem; padding: 0 1.25rem; border: 0; border-radius: 0.5rem; background: var(--text); color: var(--page); font: inherit; font-weight: 500; }
    </style>
    <script>
      var picked;
      try { picked = localStorage.colorScheme; } catch (e) {}
      var dark = picked === "dark" || (picked !== "light" && matchMedia("(prefers-color-scheme: dark)").matches);
      document.documentElement.classList.toggle("dark", dark);
      setInterval(function () {
        if (document.hidden) return;
        fetch("/", { cache: "no-store", redirect: "manual" }).then(function (response) {
          if ([502, 503, 504].indexOf(response.status) < 0) location.reload();
        }, function () {});
      }, 3000);
    </script>
  </head>
  <body>
    <main>
      <h1>Server nicht erreichbar</h1>
      <p>ferrofolio lädt alle Daten vom Server und speichert keine auf diesem Gerät. Prüfe die Internetverbindung, das Heimnetz oder VPN und ob der Server läuft.</p>
      <button type="button" onclick="location.reload()">Erneut versuchen</button>
    </main>
  </body>
</html>
`;

function outOfReach(status) {
  return new Response(OUT_OF_REACH, {
    status,
    headers: { "content-type": "text/html; charset=utf-8", "cache-control": "no-store" },
  });
}

async function load(request) {
  try {
    const response = await fetch(request);
    return [502, 503, 504].includes(response.status) ? outOfReach(response.status) : response;
  } catch {
    return outOfReach(503);
  }
}

self.addEventListener("install", () => self.skipWaiting());
self.addEventListener("activate", (event) => event.waitUntil(self.clients.claim()));
self.addEventListener("fetch", (event) => {
  const { mode, url } = event.request;
  // Sign-in and bank redirects run through the API, and their cookies must
  // reach it exactly as the browser sends them.
  if (mode !== "navigate" || new URL(url).pathname.startsWith("/api/")) return;
  event.respondWith(load(event.request));
});
