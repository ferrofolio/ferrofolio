# ferrofolio API

Everything lives under `/api/v1` and is described in
`/api/v1/openapi.json`. Sign up or log in with `POST /api/v1/auth/signup` or
`/api/v1/auth/login`. The response holds a session token: apps send it as
`Authorization: Bearer <token>`, browsers get it as an HttpOnly cookie and add
the header `X-Ferrofolio-Csrf: 1` to requests that change data.

A new password needs at least 14 characters and at most 1024 bytes (`422` with
code `invalid`) and must be hard to guess (`422` with code `weak_password`):
common passwords, simple patterns and the user's own names are refused. Only
the first 32 characters are judged, so a longer password is refused if those
alone are easy to guess. Clients can check the length themselves and should
show both rules before the user submits.

| Area | Routes |
| --- | --- |
| Auth | `auth/signup`, `auth/login`, `auth/logout`, `auth/me`, `auth/password`, `auth/credentials` |
| Passkeys | `auth/passkeys/signup/…`, `auth/passkeys/register/…` (see below), `auth/passkeys/login/…` (each `start` and `finish`) |
| Single sign-on | `auth/oidc/start`, `auth/oidc/link`, `auth/oidc/callback` |
| Portfolios | `portfolios`, `portfolios/{id}` (`DELETE` first ends the consents of all its connected banks and lists those the bank may still honour in `open_consents`; if Enable Banking cannot be reached, it answers `502` and the portfolio stays), `…/members` (share as editor or viewer), `…/transfer`, `…/summary` |
| Accounts | `…/accounts`, `…/accounts/{account_id}/balances` |
| Positions | `…/accounts/{account_id}/holdings` (add), `…/holdings`, `…/holdings/{holding_id}`, `…/holdings/{holding_id}/transactions` |
| Savings plans | `…/savings-plans`, `…/savings-plans/{plan_id}` |
| History | `…/history`, `…/accounts/{account_id}/history`, `…/holdings/{holding_id}/history` |
| Market data | `market-data` (providers and schedule), `instruments/search?q=…`, `…/quotes/refresh` |
| Interest and bookings | `…/accounts/{account_id}/bookings` (interest, deposits, withdrawals, fees), `…/accounts/{account_id}/interest` |
| Bank connections | `enable-banking/app` (the user's own Enable Banking application: `GET` setup and return address, `PUT` id and key, checked with Enable Banking first, `DELETE` also disconnects its banks), `banks?country=DE`, `…/connections` (start: returns the bank's login URL), `…/connections/{connection_id}` (`DELETE` disconnects; like removing the application, it lists consents the bank may still honour in `open_consents`), `…/connections/{connection_id}/sync`, `connections/enable-banking/callback` |
| CSV import | `…/accounts/{account_id}/import`: broker export (`target: transactions`) or bank statement (`target: bookings`), with `dry_run` for a preview |
| CSV export | `…/accounts/{account_id}/export`, `…/export?view=movements\|positions` (all accounts), each with `locale=en\|de` |
| Performance | `…/performance?range=1m\|3m\|6m\|ytd\|1y\|3y\|5y\|max`: TTWROR and XIRR in all, per securities account and per position; `accounts=<id>,<id>` limits it to those accounts |
| Savings goals | `…/savings-goals`, `…/savings-goals/{goal_id}`, `…/accounts/{account_id}/goal-weighting` |
| Admin | `admin/invitations`, `admin/backups`, `admin/backups/{name}/restore` |

Restoring a backup replaces all data and ends every session. It takes the same
confirmation as adding a passkey, below. Meanwhile every other request gets a
`503` with the code `maintenance`; try again a little later.

Adding a passkey to an account (`auth/passkeys/register/start`) takes its
`current_password`: `401` if it is wrong, `429` after too many attempts. An
account without a password first calls `auth/passkeys/register/confirm`, passes
the challenge to `navigator.credentials.get()` and sends the answer as
`confirmation` (`challenge_id` and `credential`). Without the one that applies
the answer is `422`. Accounts with a linked single sign-on identity get `403`.

`POST auth/oidc/link` adds a single sign-on identity to the signed-in account
and takes the same `current_password` or `confirmation`. It answers with the
`url` to send the browser to and a cookie the browser needs on its way back, so
call it from that browser. Afterwards the account can no longer add passkeys.
An account without a password that already has such an identity cannot add
another one.

Portfolios that are not shared with a user answer 404, admins included.

A portfolio can have several securities accounts, each with its own positions,
and the same security can be in more than one of them. Positions entered with
the same ISIN, or without one and with the same symbol, have the same
`instrument`; symbols of crypto and of securities are kept apart. It is the key
prices are looked up by, and the web UI adds positions up by it. A symbol can
stand for different securities on different exchanges, so a client that has to
be sure should rely on `isin`. Amounts are in the currency of each account;
`value_base` and `cost_base` are in that of the portfolio. Totals cover
all accounts that are not archived.

Errors have a JSON body with a stable `code` and a `message`. Internal
errors (500) also carry an `error_id`, under which the backend's log names the
cause. The answer itself has it as `cause` only if the backend checked the
login for this request and it is an admin's. Everyone else, routes that never
look at the login (such as `system`) and demo servers get the `error_id` alone.

A savings goal has a `target`, a `priority` from 1 to 5 and the accounts it
draws on (`account_ids`, in the target's currency, no credit cards). An account
that a goal uses cannot become a credit card. Nothing is booked: the `summary`
works out from the current account values what each goal has (`saved`), what it
lacks (`missing`) and which account holds it, and returns the accounts as well,
so that both belong together. Goals of priority 1 are filled up to their target
first, across all accounts, then those of priority 2, and so on. A goal uses its
first account first. When the money on an account is not enough for all goals of
the same priority, they share it by target, or by the weights set with
`goal-weighting` (`mode: custom`); a goal that has reached its target leaves its
share to the others. When money would be left on one account while a goal that
cannot use it is short, goals that can use it move there. Cash that no goal uses
is `unallocated_cash`; an overdrawn account counts as zero. A portfolio can have
50 goals, and a goal 20 accounts. Reserves that became goals keep all of theirs,
even if that is more; only further accounts are refused. A reserve with accounts
in several currencies became one goal per currency.

A new goal can bring its own `id`, a random UUID. If the answer to a `POST` was
lost, send it again with the same `id`: the goal is not created twice, and the
answer is the existing one, unchanged, with status 200 instead of 201. An `id`
that is in use elsewhere, or whose goal was deleted, gets a 409.

An account can pay interest: `interest` on the account holds the rate in
percent a year and how often it is credited (`monthly`, `quarterly`,
`half_yearly`, `yearly`, at the end of each calendar period). Interest accrues
daily on the recorded end-of-day balance (actual/365). With `auto_book` the
server books it at the end of each period that ends after it was switched on,
and raises the balance by it unless a newer balance was recorded. Interest
booked by hand for a period it already credited is refused with 409, so the
balance is not raised twice; new terms apply from the running period on.
Deleting a booking undoes the balance change it made, unless a newer balance
was recorded since. The
`interest` endpoint returns the running and the last period, what was booked,
and the effective yield of the last twelve months.

The CSV import takes the file base64-encoded (UTF-8 or Windows-1252,
separated by `;`, `,` or tabs, up to 5 MB). Columns are recognised by their
German or English headers; `mapping` corrects single columns by header name,
and an empty name drops a column. If a needed column is not recognised, a
`dry_run` names it in `problem` and lists the file's `columns` to choose from.
Whether `1.234` is a thousand or a decimal, and whether `03/05/2026` is in May
or March, is read off the other values in the file. If none of them tells, the
answer sets `unclear_numbers` or `unclear_dates`; `decimal_mark` (`comma`,
`point`) and `date_order` (`day_first`, `month_first`) in the request decide it.
A `dry_run` counts in `imported_otherwise` the new rows that were imported before
in another reading and would count twice.
Transactions need a date and an ISIN or
name; positions that do not exist yet are created, and their quotes are
fetched afterwards. A position kept by hand keeps its units as the opening
balance, with the imported trades on top (`kept_by_hand` names them).
Bookings need a date and an amount; a balance column records the closing
balance of each day, and interest of a period already booked automatically is
skipped. Rows are imported one by one: every row gets an id from its content,
so after an interruption the same file can be imported again, and a file
imported twice, or two overlapping exports, add nothing twice. The answer
lists each row with what became of it (`new`, `duplicate`, `skipped`,
`error`).

The CSV export writes movements (trades, dividends, bookings, recorded
balances) in the columns the import reads, so an exported account can be
imported elsewhere. Booking amounts are signed (credits positive); a day's
recorded balance stands in the `Balance` column of its last movement, or on a
row of its own. `locale=en` (default) writes `,`, decimal point and ISO dates;
`locale=de` suits German Excel (`;`, decimal comma, `dd.mm.yyyy`, UTF-8 with
BOM) and has German headers. The portfolio export adds the account columns; `view=positions` lists
what each account holds today, with balances for accounts without positions.

Values look the same whatever the language of the user, in the API and in the
database: amounts are decimal strings with a point and no grouping (`1234.5`),
days are `YYYY-MM-DD`, times are ISO 8601 in UTC (`2026-12-31T15:34:58.823Z`)
and currencies are ISO 4217 codes. The `summary` adds them up per currency. Two things
are converted with stored ECB reference rates. Current figures use the latest
rate, whatever the day of the quote. The histories and `performance` convert a
quote with the last rate up to its own day, also where its price still counts on
later days, and accounts with the last rate up to each day.

- Quotes, into the currency of the account. Without a rate for one that needs it,
  the quote is not used: the position has its manual price or none, and
  `performance` and the histories of accounts and portfolios count one without a
  price at its cost.
- Accounts, into the base currency for `history` and `performance` of a whole
  portfolio and for `value_base` and `cost_base` of a position. Without a rate,
  `history` leaves out the days that need it, `performance` the days and
  payments, and the two fields are null.

The first download of rates covers 90 days. Days before the first stored rate
use that one, so older converted figures are estimates.
`FERROFOLIO_FX_RATES=off` only stops the download; stored rates stay in use.
