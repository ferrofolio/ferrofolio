# ferrofolio

A self-hosted portfolio and net-worth tracker, written entirely in Rust.

- **Headless first.** The backend runs on its own as a Docker container and is
  fully usable through its API. The web UI is an optional second container;
  native iOS and Android apps will use the same API.
- **Manual and synced balances.** Keep balances by hand, sync bank accounts via
  [Enable Banking](https://enablebanking.com), or both.
- **Reserves.** Group cash by purpose: instant-access, fixed-term, cash flow on
  the current account, emergency fund.
- **Plugins.** Extra data sources (e.g. Scalable Capital, price feeds) as
  sandboxed WebAssembly components or sidecar processes.
- **Multi-user.** Many users, many portfolios, each with one owner who can
  share it. Login with passkeys, password, or OIDC (e.g. Pocket-ID).
- **Optional per-portfolio encryption** with keys bound to the members' logins.

> Status: early development (milestone M0, the foundation). Not usable yet.

## Repository layout

| Path | What it is |
| --- | --- |
| `crates/ferrofolio-core` | Domain model: money, accounts, reserves, permissions. No I/O. |
| `crates/ferrofolio-types` | API request/response types shared by server and clients. |
| `crates/ferrofolio-server` | The backend (`ferrofolio` binary): axum HTTP API, SQLite, config. |
| `crates/ferrofolio-plugin-sdk` | Plugin manifest (`plugin.toml`) and data shapes. |
| `web` | Web UI: Leptos (WASM) + Tailwind CSS v4, design based on [shadcn/ui](https://ui.shadcn.com). |
| `docker` | Dockerfiles for the `backend` and `web` images. |

## Running it

```sh
cp docker-compose.example.yml docker-compose.yml
mkdir -p secrets && openssl rand -base64 48 > secrets/master_key.txt
docker compose up -d
```

The backend listens on port 8080; the web UI on port 3000. Remove the `web`
service for a headless install.

The first account created on an empty server becomes admin. If
`FERROFOLIO_ADMIN_USERS` is set, only one of those usernames can claim it.
After that, `FERROFOLIO_SIGNUP` decides who may sign up. With the default
`invite`, an admin creates invitations in the API or on the command line:

```sh
docker compose exec backend ferrofolio invite          # prints a token
docker compose exec backend ferrofolio invite --admin --days 3
```

## Prices

Positions with an ISIN (or a crypto code) get prices automatically. The
backend asks Börse Frankfurt/Xetra first and Yahoo Finance second, keeps the
first plausible answer, converts foreign currencies with ECB reference rates
and refreshes every four hours. A provider that keeps failing is paused for a
while. Positions set to *manual* keep the price you enter. Providers, order,
interval and history are set in `docker-compose.yml`
(`FERROFOLIO_QUOTES_*`, `FERROFOLIO_FX_RATES`). The backend must be able to
reach `api.live.deutsche-boerse.com`, `query1.finance.yahoo.com` and
`www.ecb.europa.eu`.

The design (provider trait, registry with fallback, circuit breaker, quotes
per day and source) follows [Wealthfolio](https://github.com/afadil/wealthfolio)'s
market-data crate; the code is our own.

## API

Everything lives under `/api/v1` and is described in
`/api/v1/openapi.json`. Sign up or log in with `POST /api/v1/auth/signup` or
`/api/v1/auth/login`. The response holds a session token: apps send it as
`Authorization: Bearer <token>`, browsers get it as an HttpOnly cookie and add
the header `X-Ferrofolio-Csrf: 1` to requests that change data.

| Area | Routes |
| --- | --- |
| Auth | `auth/signup`, `auth/login`, `auth/logout`, `auth/me`, `auth/password`, `auth/credentials` |
| Passkeys | `auth/passkeys/signup/…`, `auth/passkeys/register/…`, `auth/passkeys/login/…` (each `start` and `finish`) |
| Single sign-on | `auth/oidc/start`, `auth/oidc/callback` |
| Portfolios | `portfolios`, `portfolios/{id}`, `…/members` (share as editor or viewer), `…/transfer`, `…/summary` |
| Accounts | `…/accounts`, `…/accounts/{account_id}/balances`, `…/accounts/{account_id}/allocations` |
| Reserves | `…/reserves`, `…/reserves/{reserve_id}` |
| Admin | `admin/invitations` |

Login methods:

- **Passkeys** are the preferred way in. An account can be created with a
  passkey alone, and more passkeys can be added later. They need
  `FERROFOLIO_PUBLIC_URL`, whose host is the relying party ID: a web UI can
  use them only on that host or one of its subdomains. Listing another
  domain in `FERROFOLIO_CORS_ORIGINS` passes the server's origin check, but
  browsers still refuse those passkeys there.
- **Single sign-on** with any OpenID Connect provider, tested against the
  flow Pocket-ID uses (authorization code with PKCE). Register
  `<FERROFOLIO_PUBLIC_URL>/api/v1/auth/oidc/callback` as redirect URI. The first
  login creates the account if sign-up allows it (`oidc_only` allows it only
  this way); signed-in users can link an identity with `?link=true`. Members of
  `FERROFOLIO_OIDC_ADMIN_GROUP` become admins.
- **Username and password**, with Argon2id. After 10 failed attempts a
  username is locked for 15 minutes.

The last login method of an account cannot be removed.

Portfolios that are not shared with a user answer 404, admins included.
Amounts are decimal strings and are summed per currency; there is no currency
conversion yet.

Images for `linux/amd64` and `linux/arm64` are public on GitHub Container
Registry: `ghcr.io/ferrofolio/ferrofolio-backend` and
`ghcr.io/ferrofolio/ferrofolio-web`. Tags: `latest` and `<version>` for
releases, `main` for the current main branch, and `pr-<number>` for pull
requests from this repository, so a change can be tried before it is merged.
Pull requests from forks are only built, not published. A `pr-<number>` tag
always points at the latest successful build of that image; to be sure that
backend and web come from the same commit, use the `sha-<commit>` tags.

All configuration is done with `FERROFOLIO_*` environment variables; every
variable can also be read from a file via `<NAME>_FILE` (Docker secrets). See
`docker-compose.example.yml` for the full list, or run `ferrofolio config` to
print the effective configuration with secrets hidden. `secrets/` is ignored
by Git and excluded from Docker builds, so keys stored there stay local.

## Demo

`FERROFOLIO_DEMO=true` turns a server into a public demo: it seeds a sample
household for the shared login `demo` / `ferrofolio-demo`, shows that login on
the login screen, closes sign-up and resets the data every
`FERROFOLIO_DEMO_RESET` (default `1h`, or `off`).

A read-only demo also runs on Cloudflare Workers' free plan, see
[`deploy/cloudflare`](deploy/cloudflare/README.md).

## Development

```sh
# Backend
cargo test
FERROFOLIO_DATA_DIR=./data FERROFOLIO_CORS_ORIGINS=http://localhost:3000 cargo run -p ferrofolio-server

# Web UI (needs Trunk: https://trunkrs.dev)
cd web && trunk serve        # http://localhost:3000, talks to the backend from web/config.json
```

## License

ferrofolio is free software under the [GNU Affero General Public License v3.0 or later](LICENSE).
If you run a modified version as a network service, you must offer its source code to its users.
The name "ferrofolio" and its logo are not covered by the license.
