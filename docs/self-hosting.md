# Setup guide

Ferrofolio runs in Docker on a computer you control. This guide covers installing, reaching it from other devices,
updating, backups and the optional settings.

> [!WARNING]
> **Ferrofolio is not production ready.** The project is currently under heavy rewrite and is not reliable yet.
> Expect bugs and updates that break things, and keep [backups](#your-data-and-backups) of your data.

## What you need

- A computer that stays switched on, such as a home server, a NAS or a small PC, with
  [Docker](https://docs.docker.com/get-started/get-docker/) and Docker Compose.
- [Git](https://git-scm.com/downloads) to download the code.

Ferrofolio does not publish ready-made images yet. The example [docker-compose.yml](../docker-compose.yml) builds them
from this repository.

## Install

```sh
git clone https://github.com/ferrofolio/ferrofolio.git
cd ferrofolio
docker compose up -d --build
```

This starts two containers:

| Container | Port | Content |
|---|---|---|
| `ferrofolio-server` | 7592 | The server, which talks to your banks and stores your data |
| `ferrofolio-front` | 8080 | The web app you open in the browser |

Open <http://localhost:8080> and create your account. The encryption key you choose encrypts your data and cannot be
recovered, so keep it somewhere safe.

Because the data is encrypted with your key, the server is locked after every restart until you sign in again.
Automatic updates of your accounts only run while it is unlocked; to unlock it on start, set `USERNAME` and `PASSWORD`
(see [Settings](#settings)).

The web app works in any modern browser, on the computer and on the phone, and is the only client in this
repository: there is no desktop app. Installing the web app on the home screen is planned. Native mobile apps live in
their own repositories.

Opened over HTTPS or on `localhost`, the web app keeps its own files (not your financial data) in the browser, so it
starts faster, and offers to reload once you have updated Ferrofolio. Over plain HTTP the browser does not
allow this and the web app loads from the server each time.

## Use it from other devices

The web app connects to the server at the address in `FERROFOLIO_BASE_URL`, which is `http://localhost:7592` in the
example compose file. That address only works on the computer that runs Ferrofolio. To use it from your phone or
another computer in the same network:

1. Find the address of the computer that runs Ferrofolio in your network, for example `192.168.1.20`.
2. In `docker-compose.yml`, under `ferrofolio-front`, set `FERROFOLIO_BASE_URL=http://192.168.1.20:7592`.
3. Run `docker compose up -d` again.
4. Open `http://192.168.1.20:8080` on the other device.

> [!WARNING]
> Do not make Ferrofolio reachable from the internet. The server is not hardened for that yet (see
> [#85](https://github.com/ferrofolio/ferrofolio/issues/85)). To use it away from home, connect to your home network
> through a VPN.

## Update

In the folder of your clone:

```sh
git pull
docker compose up -d --build
```

## Your data and backups

The server keeps all its data in the `.storage` folder next to `docker-compose.yml`. The database in it is encrypted
with your key. To back it up, stop Ferrofolio with `docker compose stop`, copy the `.storage` folder somewhere safe and
start it again with `docker compose start`.

Ferrofolio has no cloud sign-in or cloud backup. The ones of upstream Finanze ran on its own services and were
removed.

## Coming from Finanze

Ferrofolio starts with a new database and is not compatible with Finanze: it refuses to open a database from Finanze
or from an earlier Ferrofolio build, so data from Finanze cannot be taken over in place. A way to export it from
Finanze and import it into Ferrofolio does not exist yet. Set Ferrofolio up as a new installation, in a directory and
with a `.storage` folder of its own. Finanze's containers use the same ports, 7592 and 8080, so stop them first.

## Optional services

### Local AI models

Ferrofolio can use AI models that run on your own hardware, so no data leaves it. See
[AI providers](features.md#ai-providers) for the options. The example compose file contains an optional
`ferrofolio-llama` service that runs [llama.cpp](https://github.com/ggml-org/llama.cpp):

1. Uncomment the `ferrofolio-llama` service.
2. Put a long random value in a `.env` file next to `docker-compose.yml`: `FERROFOLIO_LLAMA_API_KEY=...`.
3. Uncomment `FERROFOLIO_LLAMA_SERVER_URL` and `FERROFOLIO_LLAMA_SERVER_API_KEY` on `ferrofolio-server`.
4. Run `docker compose up -d`.

GGUF model files, together with their `mmproj` files, go into `./.storage/models/local`; press Refresh in the app to
list them. Models with a vision projector (`mmproj`) can read images and scanned PDFs. The comments in the compose file
cover GPU images and an external llama.cpp server.

An optional `ollama` service is included as well; connect it as a custom AI provider with the URL
`http://ollama:11434/v1`.

## Settings

The server reads these environment variables. Set them under `environment:` of `ferrofolio-server` in
`docker-compose.yml`, or in a `.env` file loaded with `env_file:`.

| Variable | Purpose |
|---|---|
| `USERNAME`, `PASSWORD` | Sign in automatically when the server starts |
| `MULTI_USER` | Allow more than one user to sign up. Only recommended for local development |
| `FERROFOLIO_PUBLIC_URL` | Address of the server as seen from your browser, see [below](#public-address) |
| `FERROFOLIO_API_SESSION` | `"false"` disables per-client API sessions, so any client that reaches the server can use the API once it is unlocked. Not recommended |
| `FERROFOLIO_API_SESSION_REMEMBER_DAYS` | Days until a "Remember me" session expires. By default it never expires |
| `FERROFOLIO_LLAMA_SERVER_URL`, `FERROFOLIO_LLAMA_SERVER_API_KEY` | Address and key of the `ferrofolio-llama` service. Values entered in the app take precedence |
| `FF_<NAME>` | Sets a feature flag, for example `FF_TR_V2_AUTH_API=OFF` for the previous Trade Republic sign-in. Only applies while `FEATURE_FLAG_URL` is unset |
| `FEATURE_FLAG_URL` | Remote source for feature flags. When set, all flags come from it and `FF_` variables are ignored. Not set by default, so no request leaves the server for it |
| `CRYPTO_DATASET_URL`, `METAL_RATES_URL` | Sources for a crypto coin snapshot and historic metal prices. Neither is set by default, so the server does not contact upstream services for them |

### Public address

`FERROFOLIO_PUBLIC_URL` is the address under which the server is reachable from your browser, for example
`https://finance.example.com`. **Enable Banking** redirects your browser back to it, to
`<address>/api/v1/entities/external/callback`, after you gave consent. That URL has to be listed as an allowed redirect
URL in your Enable Banking application.

Without this variable the address is taken from the request, including the `X-Forwarded-Proto` and
`X-Forwarded-Host` headers of a reverse proxy. The browser carries the authorization code back to the app, so serve
the server over HTTPS unless it only runs in a trusted local network; over plain HTTP that code is sent unencrypted.

## How the server works

The entry point of the server image is the Rust server `ferrofolio`. It serves the routes that have been ported to
Rust and starts the Python backend inside the container for all others; the options and environment variables stay
the same. See [rust-backend.md](rust-backend.md).
