// Worker for the public, read-only ferrofolio demo. Static assets (the web
// UI) are served by Cloudflare before this code runs; this Worker answers
// the API from snapshot.json, which `ferrofolio demo-snapshot` recorded with
// the real backend at deploy time.

import snapshot from "../snapshot.json";

interface Recorded {
  status: number;
  body: unknown;
}

interface Snapshot {
  generated_at: string;
  login: unknown;
  responses: Record<string, Recorded>;
}

const data = snapshot as Snapshot;
// The web UI's HTTP client sends a trailing "&" ("?range=1y&"), and the order
// of parameters does not matter to the real backend either.
const responses = new Map(
  Object.entries(data.responses).map(([request, recorded]) => {
    const [path, query] = request.split("?");
    return [`${path}${normalised(query)}`, recorded];
  }),
);
const COOKIE = "ferrofolio_demo";
const DAY = 86_400;

function normalised(query = ""): string {
  const params = new URLSearchParams(query);
  params.sort();
  const sorted = params.toString();
  return sorted ? `?${sorted}` : "";
}

function json(body: unknown, status = 200, headers: HeadersInit = {}): Response {
  return Response.json(body, {
    status,
    headers: { "cache-control": "no-store", ...headers },
  });
}

function apiError(status: number, code: string, message: string): Response {
  return json({ code, message }, status);
}

function signedIn(request: Request): boolean {
  const cookies = request.headers.get("cookie") ?? "";
  return cookies.split(";").some((c) => c.trim() === `${COOKIE}=1`);
}

function sessionCookie(maxAge: number): string {
  return `${COOKIE}=${maxAge > 0 ? "1" : ""}; Path=/; HttpOnly; Secure; SameSite=Lax; Max-Age=${maxAge}`;
}

async function login(request: Request): Promise<Response> {
  const demo = (data.responses["GET /api/v1/system"]?.body as { demo?: { username: string; password: string } })
    ?.demo;
  let body: { username?: string; password?: string } = {};
  try {
    body = await request.json();
  } catch {
    // Treated like wrong credentials below.
  }
  if (!demo || body.username?.trim().toLowerCase() !== demo.username || body.password !== demo.password) {
    return apiError(401, "bad_credentials", "Benutzername oder Passwort ist falsch.");
  }
  return json(data.login, 200, { "set-cookie": sessionCookie(DAY) });
}

function api(request: Request, url: URL): Promise<Response> | Response {
  const { pathname } = url;
  const method = request.method.toUpperCase();

  if (method === "POST" && pathname === "/api/v1/auth/login") return login(request);
  if (method === "POST" && pathname === "/api/v1/auth/logout") {
    return new Response(null, { status: 204, headers: { "set-cookie": sessionCookie(0) } });
  }
  if (method !== "GET" && method !== "HEAD") {
    return apiError(403, "demo_read_only", "Die Demo ist schreibgeschützt. Änderungen sind hier nicht möglich.");
  }

  const publicPaths = ["/api/v1/system", "/api/v1/openapi.json"];
  if (!publicPaths.includes(pathname) && !signedIn(request)) {
    return apiError(401, "unauthorized", "Bitte anmelden.");
  }
  if (pathname === "/api/v1/instruments/search") return json([]);

  // Recorded with the query string where it matters (e.g. ?range=1y). Figures
  // of all accounts must not pass for those of the accounts asked for.
  const recorded =
    responses.get(`GET ${pathname}${normalised(url.search)}`) ??
    (url.searchParams.has("accounts") ? undefined : responses.get(`GET ${pathname}`));
  if (!recorded) return apiError(404, "not_found", "Gibt es in der Demo nicht.");
  return json(recorded.body, recorded.status);
}

export default {
  fetch(request: Request): Promise<Response> | Response {
    const url = new URL(request.url);
    const { pathname } = url;

    // Web UI and API share one origin, so the UI calls relative URLs.
    if (pathname === "/config.json") return json({ api_url: "" });
    if (pathname === "/healthz") return json({ status: "ok" });
    if (pathname.startsWith("/api/")) return api(request, url);

    return new Response("Not found", { status: 404 });
  },
} satisfies ExportedHandler;
