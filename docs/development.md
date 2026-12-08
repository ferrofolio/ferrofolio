# Developer guide

How to run Ferrofolio from source, format the code and run the tests. Read [CONTRIBUTING](../.github/CONTRIBUTING.md)
for the rules of the project. Planned and open work is tracked in the
[GitHub issues](https://github.com/ferrofolio/ferrofolio/issues).

## Repository layout

| Path | Content |
|---|---|
| `ferrofolio/` | Python backend: `domain`, `application` and `infrastructure` layers |
| `crates/` | Rust backend, which replaces the Python backend route by route, see [rust-backend.md](rust-backend.md) |
| `frontend/app/` | React web app |
| `tests/` | Python unit and integration tests, and the generators of the Rust parity fixtures |

## Requirements

- Python 3.15
- Rust; `rustup` installs the version pinned in `rust-toolchain.toml`
- Node 26 and `pnpm` 12 for the frontend (`frontend/app/.nvmrc` and the `packageManager` field pin the versions)

## Setup

1. Clone the repository:

   ```sh
   git clone https://github.com/ferrofolio/ferrofolio.git
   cd ferrofolio
   ```

2. Create a virtual environment and activate it (pyenv is recommended to manage Python versions):

   ```sh
   python3 -m venv venv
   source venv/bin/activate
   ```

3. Install the dependencies and the Git hooks:

   ```sh
   pip install -r requirements.txt -r requirements-dev.txt -r requirements-lint.txt -r requirements-test.txt
   pre-commit install
   ```

4. Install the frontend dependencies:

   ```sh
   cd frontend/app
   pnpm install
   cd ../..
   ```

## Run

Start the backend. It stays in the foreground:

```sh
python ./ferrofolio --port 7592 --data-dir .storage --log-dir .storage/logs --log-level DEBUG --third-party-log-level DEBUG
```

In a second terminal, start the web app and point it at the backend. It is served at <http://localhost:5173>:

```sh
cd frontend/app
VITE_BASE_URL=http://localhost:7592 pnpm dev
```

To run the Rust server in front of the Python backend, as the Docker image does, see
[Running locally](rust-backend.md#running-locally) in the Rust backend guide.

The environment variables the server reads are listed in the [setup guide](self-hosting.md#settings).

## Format and lint

```sh
ruff format
ruff check

cargo fmt --all
cargo clippy --workspace --all-targets -- -D warnings

cd frontend/app
pnpm format
pnpm lint
```

The `Lint` job of CI also scans every pull request for secrets with gitleaks, lints the workflows with actionlint
(including shellcheck on their scripts) and the Dockerfiles with hadolint; `scripts/ci-local.sh --job lint` runs it
alone. A value that gitleaks takes for a secret but that is none, such as a public client identifier of a web app, gets
a `gitleaks:allow` comment at the end of its line with a word on why, written in the comment syntax of the file (`#
gitleaks:allow` in Python, `// gitleaks:allow` in TypeScript). A file without comments, such as JSON, lists the
finding's fingerprint in `.gitleaksignore` instead; the log of the job shows it with the finding. The comment only
covers the line it is on: the scan of the pull request's commits still finds the value in the commit that added it
without the comment, so the comment goes into that commit (amend it or rebase). The rules that hadolint skips, and
why, are in `.hadolint.yaml`.

## Test

```sh
pytest                   # Python backend
cargo test --workspace   # Rust backend

cd frontend/app
pnpm test                # Frontend
```

## Database migrations

The schema starts with a single genesis migration, `ferrofolio:0_genesis` in
`ferrofolio/infrastructure/repository/db/versions/genesis.py`. Ferrofolio does not open databases from Finanze or from
earlier Ferrofolio builds. A schema change is a new migration named `ferrofolio:<n>_<topic>`, with `n` counting on from
the genesis, appended in `ferrofolio/infrastructure/repository/db/version_registry.py` and covered by a test. A migration
is never edited once it is merged. After adding one, regenerate the Rust database fixtures, see
[Database](rust-backend.md#database) in the Rust backend guide.

## API capabilities

`GET /api/v1/status` lists in `server.capabilities` the API features the running server offers, next to
`server.version`. A client checks this list, not the version, to tell whether a server is too old for it. A feature
that a client may need to detect gets a value in `Capability` (`ferrofolio/domain/status.py`). Values are only added,
never renamed or removed, like everything else under `/api/v1`.

| Capability | Listed when |
|---|---|
| `apiSessions` | Login and non-guest signup return a bearer token, which the session guard (`ferrofolio/infrastructure/controller/api_session_guard.py`) requires once the data is unlocked, except on the paths and methods it exempts; not listed with `FERROFOLIO_API_SESSION=false` |

## CI checks

The checks are the jobs of [`.github/workflows/ci.yml`](../.github/workflows/ci.yml). Run them on your machine before
opening a pull request:

```sh
scripts/ci-local.sh
```

The script runs the workflow with [act](https://github.com/nektos/act) in containers and needs Docker or Podman and
`flock` (part of util-linux; on macOS `brew install flock`). With
Podman, its API socket must be running (`systemctl --user start podman.socket` on Linux with systemd,
`podman machine start` on macOS). It runs the jobs that CI would run for a pull request to `develop`, or every job
when the working tree has uncommitted changes; `--all` runs every job and `--job <id>` a single one.
