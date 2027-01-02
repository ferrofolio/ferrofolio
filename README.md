<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/images/logo-wordmark-dark.svg">
    <img src="docs/images/logo-wordmark.svg" alt="ferrofolio" height="72">
  </picture>
</p>

<p align="center">
  A self-hosted portfolio and net-worth tracker, written entirely in Rust.
</p>

<p align="center">
  <a href="https://github.com/ferrofolio/ferrofolio/actions/workflows/ci.yml"><img src="https://github.com/ferrofolio/ferrofolio/actions/workflows/ci.yml/badge.svg" alt="CI"></a>
  <a href="https://github.com/ferrofolio/ferrofolio/pkgs/container/ferrofolio-backend"><img src="https://img.shields.io/badge/docker-ghcr.io-0a0a0a?logo=docker&logoColor=white" alt="Docker images"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-AGPL--3.0-0a0a0a" alt="License: AGPL-3.0"></a>
  <img src="https://img.shields.io/badge/rust-stable-0a0a0a?logo=rust" alt="Rust stable">
</p>

<p align="center">
  <a href="#demo">Demo</a> ·
  <a href="#quick-start">Quick start</a> ·
  <a href="docs/api.md">API</a> ·
  <a href="#development">Development</a>
</p>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/overview-dark.webp">
  <img src="docs/images/overview-light.webp" alt="Overview: net worth, value of the investments, savings rate, cash and net-worth history">
</picture>

## Features

- **Headless first.** The backend runs on its own as a Docker container and is
  fully usable through its [API](docs/api.md). The web UI is an optional second
  container; native iOS and Android apps will use the same API.
- **Investments with automatic prices.** Stocks, ETFs and crypto with prices from
  Börse Frankfurt/Xetra and Yahoo Finance, value history, gains and savings plans.
- **Several brokerage accounts.** One per bank or broker, added up or one by one,
  also with the same share in more than one of them.
- **Accounts and savings goals.** Keep balances by hand and see what the money
  is for: goals with a target and a priority draw on one or more accounts, and
  goals that share an account split it by target or by your own weights.
- **Bank sync.** Balances and bookings through
  [Enable Banking](https://enablebanking.com), with each user's own application.
- **CSV import and export.** Broker exports (buys, sells, dividends) and bank
  statements, with a preview, column detection in German and English, and no
  duplicates when a file is imported twice. Every account, and the whole
  portfolio, can be exported as CSV for Excel, and imported again.
- **Installable web app.** Over HTTPS, the web UI can be added to a phone's home
  screen and opens in its own window. Without a connection it shows the figures
  loaded last. For that it keeps them unencrypted on the device until you sign
  out; a switch in the settings turns that off, and in a browser tab it is off
  unless you turn it on.
- **Multi-user.** Many users, many portfolios, each with one owner who can
  share it. Login with passkeys, password, or OIDC (e.g. Pocket-ID).
- **English and German.** The web UI follows the language of the device and falls
  back to English; the settings can fix it to one language.
- **Automatic backups.** Daily, and before every update that changes the
  database, with a command to check and restore them.
- **Demo mode.** A public demo with sample data that resets itself.

Planned, in this order: an admin area in the web UI, plugins for extra data
sources (e.g. Scalable Capital) as sandboxed WebAssembly components or sidecar
processes, more analysis (income, spending, taxes), the whole wealth with
property, loans and budgets, optional per-portfolio encryption with keys bound
to the members' logins, and finally the mobile apps.
See the [milestones](https://github.com/ferrofolio/ferrofolio/milestones).

> Status: early development; expect breaking changes.

## Screenshots

<table>
  <tr>
    <td width="50%"><a href="docs/images/depot.webp"><img src="docs/images/depot.webp" alt="Investments page: two brokerage accounts with a switch each, and their return"></a><br><sub>Investments: several brokerage accounts, shown together or one by one</sub></td>
    <td width="50%"><a href="docs/images/position.webp"><img src="docs/images/position.webp" alt="Position detail with value chart"></a><br><sub>Position with value history</sub></td>
  </tr>
  <tr>
    <td width="50%"><a href="docs/images/savings-goals.webp"><img src="docs/images/savings-goals.webp" alt="Savings goals with their progress"></a><br><sub>Savings goals: what your money is for</sub></td>
    <td width="50%" align="center"><a href="docs/images/mobile.webp"><img src="docs/images/mobile.webp" alt="Overview on a phone" width="220"></a><br><sub>On a phone</sub></td>
  </tr>
</table>

## Quick start

```sh
cp docker-compose.example.yml docker-compose.yml
mkdir -p secrets && openssl rand -base64 48 > secrets/master_key.txt
```

In `docker-compose.yml`, replace `https://finanzen.example.org` with your own
address in all three places: `FERROFOLIO_PUBLIC_URL`, `FERROFOLIO_CORS_ORIGINS`
and `FERROFOLIO_API_URL`. Then start it:

```sh
docker compose up -d
```

The backend listens on port 8080; the web UI on port 3000. Remove the `web`
service for a headless install.

The example uses one host name for both. For that, your reverse proxy has to
send `/api/` to the backend and everything else to the web UI.

The first account created on an empty server becomes admin. In the example it
has to be named `admin`; to use another name, change `FERROFOLIO_ADMIN_USERS`
first. Without that setting, whoever signs up first becomes admin. After that,
`FERROFOLIO_SIGNUP` decides who may sign up. With the default `invite`, an admin
creates invitations in the API or on the command line:

```sh
docker compose exec backend ferrofolio invite          # prints a token
docker compose exec backend ferrofolio invite --admin --days 3
```

## Demo

`FERROFOLIO_DEMO=true` turns a server into a public demo: it seeds a sample
household for the shared login `demo` / `ferrofolio-demo`, shows that login on
the login screen, closes sign-up and resets the data at every start and every
`FERROFOLIO_DEMO_RESET` (default `1h`, or `off`). A reset deletes all accounts,
so give a demo its own database; a demo refuses to start on one that holds
other accounts.

A read-only demo also runs on Cloudflare Workers' free plan, see
[`deploy/cloudflare`](deploy/cloudflare/README.md).

## More

<details>
<summary><b>Prices</b></summary>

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

</details>

<details>
<summary><b>Bank sync (Enable Banking)</b></summary>

Current and savings accounts can be read from the bank through
[Enable Banking](https://enablebanking.com) (PSD2 account information): the
balance and the booked transactions, which become bookings on the account;
interest credits are recognised as interest. The first read loads
everything the bank has, often two years or more. Banks only tell the current
balance, so the balances of the days before are worked out from the bank's
bookings and the charts show the whole history; balances you recorded or
imported yourself stay. Banks hand out bookings older than about 90 days only
shortly after the login: for a connection made with an older version,
*Erneuern* loads them.

Each user brings their own Enable Banking application, since in the free,
restricted production mode an application only reads the accounts its owner
linked to it. Under *Konten* the card *Bankverbindungen* walks through it:
create a production application in the Enable Banking control panel,
register the return address it shows
(`<FERROFOLIO_PUBLIC_URL>/api/v1/connections/enable-banking/callback`),
activate the application by linking your accounts, then upload its `.pem`
file. ferrofolio takes the application id from the file name and the key from
the file, checks both with Enable Banking before it saves them and never
shows the key again. The key is stored unencrypted in the
database, so the database file and its backups now give read access to the
linked bank accounts: keep them as private as the key itself. Bank sync needs
`FERROFOLIO_PUBLIC_URL` and is off on a public demo.

Then you pick your bank and log in there. Accounts with an IBAN
that is already tracked are taken over (bank bookings start the day after
the last booking kept by hand), the others are created. The backend
reads every six hours (`FERROFOLIO_ENABLE_BANKING_SYNC`), since banks often
allow only four reads a day without you; *Jetzt abrufen* reads at once and
does not count against that limit. After a bank's rate limit a connection
pauses for six hours. Consents run out after 90 to 180 days, depending on the
bank: *Erneuern* asks the bank again, and accounts that are taken over keep the
name you gave them. The backend must be able to reach `api.enablebanking.com`.

</details>

<details>
<summary><b>Login methods</b></summary>

- **Passkeys** are the preferred way in. An account can be created with a
  passkey alone. Adding one to an existing account needs its password, or an
  existing passkey if it has no password. Accounts with a linked single
  sign-on identity cannot add passkeys; those they have keep working.
  Passkeys need
  `FERROFOLIO_PUBLIC_URL`, whose host is the relying party ID: a web UI can
  use them only on that host or one of its subdomains. Listing another
  domain in `FERROFOLIO_CORS_ORIGINS` passes the server's origin check, but
  browsers still refuse those passkeys there.
- **Single sign-on** with any OpenID Connect provider, tested against the
  flow Pocket-ID uses (authorization code with PKCE). Register
  `<FERROFOLIO_PUBLIC_URL>/api/v1/auth/oidc/callback` as redirect URI. The first
  login creates the account if sign-up allows it (`oidc_only` allows it only
  this way); signed-in users can link an identity through the API with
  `POST /api/v1/auth/oidc/link`, which asks for the same proof as adding a
  passkey. Members of `FERROFOLIO_OIDC_ADMIN_GROUP` become admins.
- **Username and password**, with Argon2id. A new password needs at least 14
  characters and must be hard to guess, which rules out common passwords and
  the user's own name. After 10 failed attempts a username is locked for
  15 minutes. The same limit holds for the current password when a session
  changes the password or adds a passkey.

The last login method of an account cannot be removed.

</details>

<details>
<summary><b>Docker images</b></summary>

Images for `linux/amd64` and `linux/arm64` are public on GitHub Container
Registry: `ghcr.io/ferrofolio/ferrofolio-backend` and
`ghcr.io/ferrofolio/ferrofolio-web`. Tags:

- `latest`, `<version>` (e.g. `0.3.0`), `<major>.<minor>` (`0.3`) and
  `<major>` (`0`) for releases. The floating tags only ever move forward:
  rebuilding an older release does not change them.
- `edge` for the current main branch, a rolling build with every merged change,
  released or not, and `sha-<commit>` for every commit on main.

Backend and web are released together under one version, and the floating tags
move only when both images are published. Run both on the same tag; "About
ferrofolio" in the settings warns when the two do not match.

An update may change the database so that older versions cannot read it any more.
Going back, also from `edge` to `latest`, then takes the older images and a
backup of the database from before the update; what was entered since is lost.
The backend makes that backup itself before it changes the database, see
[Backups](#backups), so check the new version before entering new data.

Pull requests are not published as images; they can be tried out in the
Cloudflare demo preview.

</details>

<details id="backups">
<summary><b>Backups</b></summary>

The backend backs up its database every day into `backups` in the data
directory and keeps the last seven (`FERROFOLIO_BACKUP_INTERVAL`,
`FERROFOLIO_BACKUP_KEEP`). It also makes a backup before an update changes the
database, even if the schedule is off, and does not touch the database if that
fails; the last seven of these are kept as well. Each backup is a full copy, so
plan the disk space for it. Every backup is checked after it is written, and one
that fails is logged as an error with the cause. The check, also of
`backup verify`, finds damaged or cut-off files, but not a changed value inside
an otherwise intact one.

Admins see the backups in the web UI under *Settings*, along with the last
failure, and can make and restore one there. On the command line:

```sh
docker compose exec backend ferrofolio backup create         # kept until you delete it
docker compose exec backend ferrofolio backup list
docker compose exec backend ferrofolio backup verify <name>
```

In the web UI, a restore needs the password or a passkey and runs while the
backend keeps running: it checks a copy first, waits up to a minute for running
requests and bank syncs, backs up the current data, replaces it and signs
everyone out. Until it is done, others get an error and can try again shortly
after. Open invitations end as well. Bank connections added since the backup are
gone from ferrofolio, but may stay valid at the bank until they expire. Accounts
that only have single sign-on cannot confirm a restore there. A reverse proxy
should allow at least two minutes for an answer.

The backups made before a restore are kept for at least 30 days, whatever
`FERROFOLIO_BACKUP_KEEP` says, so you can try several backups and still go back.

On the command line, stop the backend first. This also works if the database is
damaged or the backend does not start:

```sh
docker compose stop backend
docker compose run --rm backend backup restore <name>
docker compose start backend
```

The replaced database stays next to the new one as
`ferrofolio.db.replaced-<time>`; delete it when you no longer need it. A restore
also brings back the passwords and passkeys of that time, including any that
were removed since, and on the command line the sessions as well. A backup from
a newer version needs that version.

The backups are on the same disk as the database, so copy them somewhere else
regularly, for example with `docker compose cp backend:/data/backups ./backups`.
Do not copy `ferrofolio.db` of a running server instead: it can miss recent
changes.

Backups are not encrypted. They hold everything in the database, including the
keys for bank sync, so keep them as private as the database itself. They do
**not** hold what is configured outside of it, so keep these separately:

- `docker-compose.yml` with all `FERROFOLIO_*` settings, above all
  `FERROFOLIO_PUBLIC_URL`, since passkeys only work under the same host name
- the files in `secrets/`: the OIDC client secret and the master key

</details>

<details>
<summary><b>Releases</b></summary>

Versions follow [SemVer](https://semver.org) and stay at `0.x` for now.
Releases are prepared by [release-please](https://github.com/googleapis/release-please):
it keeps a release pull request open that bumps the version and updates
`CHANGELOG.md` from the commits merged since the last release. Merging it tags
the release, publishes the GitHub release and builds the release images.
CI only checks the release pull request when the repository has a
fine-grained token with contents and pull-request write access in the
`RELEASE_PLEASE_TOKEN` secret; without it, check the version bump by hand
before merging.
To build the images for a tag made by hand, run the "Docker images" workflow
manually with its version.

Pull requests are squash-merged, so their title has to follow
[Conventional Commits](https://www.conventionalcommits.org): `feat: …` for a
new feature, `fix: …` for a bug fix, `feat!: …` for a breaking change, and
`docs`, `refactor`, `perf`, `test`, `build`, `ci`, `chore`, `style` or
`revert` for everything else. A CI check enforces this.

The web UI's footer shows which build is running: the version for releases,
the commit for `edge` builds and the pull request for previews, each linked
to GitHub. Settings, "About ferrofolio", adds the channel and build date of the
web UI and the backend. Twice a day the backend asks GitHub's API for the
latest release (`api.github.com`), and the footer points to it when it is
newer. The request carries only the version, but GitHub sees the server's IP
address; `FERROFOLIO_UPDATE_CHECK=false` turns it off, and
`FERROFOLIO_UPDATE_CHECK_URL` points it at another endpoint with the same
answer as GitHub's latest-release API.

</details>

<details>
<summary><b>Configuration</b></summary>

All configuration is done with `FERROFOLIO_*` environment variables; every
variable can also be read from a file via `<NAME>_FILE` (Docker secrets). See
`docker-compose.example.yml` for the full list, or run `ferrofolio config` to
print the effective configuration with secrets hidden. `secrets/` is ignored
by Git and excluded from Docker builds, so keys stored there stay local.

</details>

## API

Everything lives under `/api/v1` and is described in `/api/v1/openapi.json`.
Apps send a session token as `Authorization: Bearer <token>`; browsers use an
HttpOnly cookie. See [docs/api.md](docs/api.md) for the routes.

## Development

```sh
# Backend
cargo test
FERROFOLIO_DATA_DIR=./data FERROFOLIO_CORS_ORIGINS=http://localhost:3000 cargo run -p ferrofolio-server

# Web UI (needs Trunk: https://trunkrs.dev)
cd web && trunk serve        # http://localhost:3000, talks to the backend from web/config.json
```

The web UI's texts are written in English inside `t!("…")`; their translations
are in `web/locales/<language>.json`, with the English text as the key. The
tests of `ferrofolio-web` list missing and unused translations, and messages of
the backend that the web UI does not translate. A new language takes such a file
and an entry in `web/src/i18n.rs` and `web/src/format.rs`.

The screenshots in this README show a normal install with a made-up household:
`node scripts/screenshots.mjs` fills a new, empty one and takes them
(instructions in the script).

### Repository layout

| Path | What it is |
| --- | --- |
| `crates/ferrofolio-core` | Domain model: money, accounts, savings goals, permissions. No I/O. |
| `crates/ferrofolio-types` | API request/response types shared by server and clients. |
| `crates/ferrofolio-server` | The backend (`ferrofolio` binary): axum HTTP API, SQLite, config. |
| `crates/ferrofolio-plugin-sdk` | Plugin manifest (`plugin.toml`) and data shapes. |
| `web` | Web UI: Leptos (WASM) + Tailwind CSS v4, design based on [shadcn/ui](https://ui.shadcn.com). |
| `docker` | Dockerfiles for the `backend` and `web` images. |

## License

ferrofolio is free software under the [GNU Affero General Public License v3.0 or later](LICENSE).
If you run a modified version as a network service, you must offer its source code to its users.
The name "ferrofolio" and its logo are not covered by the license.
