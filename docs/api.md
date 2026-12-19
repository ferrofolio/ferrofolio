# ferrofolio API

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

Portfolios that are not shared with a user answer 404, admins included.
Amounts are decimal strings and are summed per currency; there is no currency
conversion yet.
