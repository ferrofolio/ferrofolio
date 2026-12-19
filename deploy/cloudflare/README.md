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

## Deploying

The workflow `.github/workflows/demo.yml` deploys on every push to `main`,
and weekly to refresh the prices. It needs two repository secrets:

| Secret | Where to get it |
| --- | --- |
| `CLOUDFLARE_API_TOKEN` | Cloudflare dashboard, My Profile, API Tokens, template "Edit Cloudflare Workers" |
| `CLOUDFLARE_ACCOUNT_ID` | Workers & Pages overview, right-hand side |

The demo is then at `https://ferrofolio-demo.<your-subdomain>.workers.dev`;
a custom domain can be added in the Worker's settings.

## By hand

```sh
(cd web && trunk build --release)
cd deploy/cloudflare
npm ci
npm run snapshot      # cargo run -p ferrofolio-server -- demo-snapshot
npx wrangler dev      # http://localhost:8787
npx wrangler deploy   # needs `npx wrangler login` first
```

Set `FERROFOLIO_QUOTES_PROVIDERS=off FERROFOLIO_FX_RATES=off` for the snapshot
to keep the built-in sample prices instead of live ones.
