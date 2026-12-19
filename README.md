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

The backend listens on port 8080 (`/healthz`, `/api/v1/system`,
`/api/v1/openapi.json`); the web UI on port 3000. Remove the `web` service for a
headless install.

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
