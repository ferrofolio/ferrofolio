# ferrofolio demo on Cloudflare Workers

A public, read-only demo that fits Cloudflare's free Workers plan.

The backend cannot run inside a Worker (it needs SQLite and a tokio runtime),
so the demo is a snapshot taken with the real backend:

1. `trunk build --release` builds the web UI into `web/dist`.
2. `ferrofolio demo-snapshot` seeds the demo household into an in-memory
   database (fetching live prices if market data is on), logs in and records
   every API answer the web UI loads into `snapshot.json`.
3. The Worker (`src/index.ts`) serves `web/dist` as static assets and answers
   `/api/*` from the snapshot. Login takes the demo credentials and sets a
   cookie; anything that would change data gets a 403 "read-only" answer.
   Performance limited to `accounts` is recorded per depot; other choices of
   accounts get a 404.

## Deploying with Workers Builds

Cloudflare builds and deploys the demo itself on every push, through the Git
integration of Workers. No GitHub secrets or tokens are needed. In the
Cloudflare dashboard, Workers & Pages, Create, Import a repository (or, for an
existing Worker, Settings, Build, Connect):

| Setting | Value |
| --- | --- |
| Repository | `ferrofolio/ferrofolio` |
| Worker name | `ferrofolio-demo` (must match `name` in `wrangler.jsonc`) |
| Git branch | `main` |
| Root directory | `deploy/cloudflare` |
| Build command | `bash build.sh` |
| Deploy command | `npx wrangler deploy` (the default) |
| Preview command | `bash preview.sh` |
| Build watch paths, include | `*` (the default) |
| Build watch paths, exclude | `*.md`, `docs/*`, `.github/*`, `docker/*`, `scripts/*`, `LICENSE`, `.gitignore`, `.dockerignore`, `docker-compose.example.yml`, `rustfmt.toml`, `release-please-config.json`, `.release-please-manifest.json` |

`build.sh` installs Rust and Trunk (the build image has neither), builds the
web UI and records the snapshot; a fresh build takes roughly 5 to 10 minutes on the free
plan's 2 vCPUs, within the 20-minute limit. The demo is then at
`https://ferrofolio-demo.<your-subdomain>.workers.dev`; a custom domain can
be added in the Worker's settings. Prices in the snapshot are those of the
last build; "Retry build" on the latest deployment refreshes them.

`build-info.mjs` tells the build which version it is: on `main` the
footer shows the commit, on other branches the pull request (looked up by
`WORKERS_CI_BRANCH`), with a "PR 26" badge beside the logo.

Preview builds of other branches name the pull request in the browser tab,
such as "ferrofolio · PR 26 · Fix the chart", so several open previews can
be told apart. A preview installed on a phone gets the same name, with "PR 26"
under its icon. `preview-title.mjs` looks the pull request up by
`WORKERS_CI_BRANCH` in GitHub's public API and falls back to the branch name.

Install a preview from its branch address,
`https://<preview-name>-ferrofolio-demo.<your-subdomain>.workers.dev`, which
follows every push; the Worker's "Previews" section lists it. The address in
the pull request comment can belong to a single deployment, and an app
installed from there stays on that build.

### Skipping previews

Pushes that only touch the excluded watch paths start no build. For source
changes with no visible effect, such as removed comments, the preview is
skipped (`preview-skipped.sh`) when

- the branch is `openhands/comment-cleanup/*`, or
- the subject of the last pushed commit contains `[skip preview]`.

The build then ends without compiling or uploading anything, and an earlier
preview of the branch stays as it was. After a marked commit, a later push
without the marker builds again; on `openhands/comment-cleanup/*` every push is
skipped, so use another branch name to get a preview. `main` is never skipped
this way.

The GitHub workflow `.github/workflows/demo.yml` only checks that the demo
still builds; it does not deploy. On `main` it ignores the same paths as the
watch paths above, except for changes to the workflow itself. For pull requests
`ci.yml` starts it, for the areas listed in `.github/changed-areas.sh`.

## By hand

```sh
(cd web && trunk build --release)
cd deploy/cloudflare
npm ci
npm run build         # bash build.sh: web UI and snapshot
npx wrangler dev      # http://localhost:8787
npx wrangler deploy   # needs `npx wrangler login` first
```

Set `FERROFOLIO_QUOTES_PROVIDERS=off FERROFOLIO_FX_RATES=off` for the snapshot
to keep the built-in sample prices instead of live ones.
