# Rust backend

The backend moves from Python to Rust one route at a time. This document describes the state of
that port and the rules for continuing it.

## Request flow

```mermaid
flowchart LR
  C[Browser or app] -->|port 7592| R[Rust server<br/>crates/server]
  R -->|ported routes| U[Rust use cases<br/>crates/core-app]
  R -->|everything else,<br/>unchanged| P[Python backend<br/>127.0.0.1, internal port]
```

The `ferrofolio` binary is the entry point of the server image. It first takes the public port, then binds a loopback
socket for the Python backend, starts Python as a child process that serves that socket (`--socket-fd`), and waits
until Python has answered an HTTP request on it. Only then does it listen on the public port; connections made
earlier are refused, as by the Python server. Because the gateway created the backend socket and only the child holds it, no other process can answer
in Python's place.

- **Forwarding.** Method, path, query, body and headers, including `Host`, `Authorization` and `X-Forwarded-*`, reach
  Python unchanged, except that the token of a valid session becomes the backend token and a login asks for a lasting
  one (see [Sessions](#sessions)). Hop-by-hop headers are removed and the client address is appended to `X-Forwarded-For`, which
  uvicorn trusts from the loopback interface; a body without a known length is sent on with chunked framing, whatever
  the method. Responses are streamed, so long fetches, downloads and the MCP endpoint
  keep working. If Python cannot be reached the server answers `502` with the code `BACKEND_UNAVAILABLE`.
- **Lifecycle.** `SIGTERM` or `SIGINT` stops the public server, gives open requests three seconds, then sends
  `SIGTERM` to Python and kills it after six more seconds, which stays within Docker's default stop timeout of ten
  seconds. If Python exits on its own, the server exits with an error; with a
  restart policy such as the `unless-stopped` of the example compose file, Docker starts both again, otherwise the
  container stays stopped until someone restarts it.
- **Options.** The server accepts the options of `ferrofolio/args.py` and passes them on, except that `--port` cannot be
  `0`: Python builds redirect URLs with that port. `--log-level NONE` silences the server's console output entirely.
  Python is started with
  the inherited socket, `--host 127.0.0.1`, its port and `--public-port <public port>`, which keeps the redirect URLs it builds for
  GoCardless and the ChatGPT sign-in on the public port. Without `--data-dir`, the server takes Python's default,
  `appdirs.user_data_dir("Ferrofolio")` (`$XDG_DATA_HOME/Ferrofolio`, else `~/.local/share/Ferrofolio`, on macOS
  `~/Library/Application Support/Ferrofolio`), as `ferrofolio/data_dir.py` does, and passes it on, so that both use the
  same directory. Additional settings:

| Variable / option | Default | Meaning |
|---|---|---|
| `FERROFOLIO_BACKEND_PORT` / `--backend-port` | `0` (a free port) | Loopback port for the Python backend |
| `FERROFOLIO_PYTHON` / `--python` | `python3` | Interpreter that starts the backend |
| `FERROFOLIO_BACKEND_APP` / `--backend-app` | `ferrofolio` | Path of the Python package |

## Crates

| Crate | Python counterpart | Content |
|---|---|---|
| `core-domain` | `ferrofolio/domain` | `Dezimal`, calendar arithmetic with `dateutil.relativedelta` semantics, Python's `datetime` as the backend stores it, the settings, domain types and errors as they are needed; `json_order` reads the key order of JSON text where it reaches what Python stores (serde_json's map sorts keys) |
| `core-app` | `ferrofolio/application` | Ports such as `Clock`, `LoanCalculatorPort` and `ConfigPort` with their writing halves (`LabelStore`, `TransactionLabelPort`, ...), use cases, the loan calculator, the rule-based half of the transaction labeler (`services::transaction_labeler`), the rate of return of the gains timeline (`services::xirr`, the only module where the workspace allows float arithmetic, see [The timelines](#the-timelines)); depends on `indexmap` (already in the workspace) for the loans by hash and Python's dict order; the forecast (`use_cases::forecast`); the market data ports (`ports::market`, asynchronous, returning boxed futures so that the layer needs no runtime) with the exchange rates (`use_cases::get_exchange_rates`) and the Euribor; the instrument and crypto asset searches (`use_cases::get_instruments`, `use_cases::search_crypto_assets`) and the cache of instrument prices (`InstrumentPriceHistoryPort`); since slice P8c the writes of whole positions (`services::position_snapshot`, `services::manual_historic`, see [Whole positions](#whole-positions)) and the computation of the net worth timeline |
| `infra-db` | `ferrofolio/infrastructure/repository` | Opens the encrypted database, reads its migration state, writes in one transaction at a time (`Database::write`, see [Routes that write the database](#routes-that-write-the-database)); `pyjson` writes JSON as Python's `json.dumps`; repositories that write the settings, labels, labeling rules, the labels, transfer pairs and settlement links of transactions, the ignored recurring movements, the periodic and pending flows, the names of crypto wallets, the manual contributions and the records of manual imports, the templates and the MCP configuration, and that delete crypto wallets, manual transactions, entries of the history and properties, and repositories that read it (settings, labels, flows, contributions, positions, entities, integrations, transactions, history, ignored recurring movements, real estate, templates, MCP configuration, the snapshots, transactions, splits and settlements of the gains timeline, the stored net worth points and mortgage valuations), and the cache of instrument prices, splits and symbols the gains timeline reads and writes (`instrument_history`); since slice P8c the position writer (`position_write`: every product of a snapshot), the manual tracking data, the crypto asset registry, the throttle of the tracked updates, the manual rows of the history, investment transactions, entities, last fetches and the stored net worth points |
| `infra-http` | `ferrofolio/infrastructure/client/http` | The one outbound HTTP client of the backend: hyper-util's pooled client with rustls, deadlines, bounded bodies, capped redirects, a Ferrofolio User-Agent, JSON, retries with backoff as `backoff.py`, the first message of a WebSocket (justETF's live quotes), and a fake upstream for tests (feature `fake-upstream`); see [Market data](#market-data) |
| `infra-market` | `ferrofolio/infrastructure/client/rates`, `client/instrument`, `client/interests/ecb_client.py`, `file_storage/exchange_rate_file_storage.py` | The market data adapters with Python's in-memory caches: fiat rates, metal prices (current and historic), crypto prices, search and details (DIA, CoinGecko, the coin datasets), the instrument providers (Yahoo, TradingView, Finect, extraETF, justETF, the local ETF list in `data/etfs.json`) and their adapter, the Euribor, `rates.json`, and the job scheduler of the refresh (`Market`) |
| `server` | `ferrofolio/infrastructure/controller`, `server.py`, `infrastructure/api_session`, `infrastructure/user_files`, `infrastructure/file_storage` (deleting uploaded files) | Forwarding, process management, API sessions, unlocking the database at a login, ported routes, the refresh of the exchange rates at startup |

`Dezimal` reproduces Python's `decimal` arithmetic in its default context: every result of `+ - * /` is the exact
result rounded to 28 significant digits with `ROUND_HALF_EVEN`, and integer powers follow libmpdec. Values below
10^-999999 become subnormal and keep fewer digits, down to the smallest one, 10^-1000026; a result of at most half
of that rounds to zero, as in Python. A decimal with a bounded scale such as
`rust_decimal` (at most 28 decimal places and a 96-bit coefficient) cannot reproduce 28 significant digits in
general: `150 × (0.01 / 12)` is 0.125 in Python, rounded to cents with `ROUND_HALF_UP` that is 0.13, while `rust_decimal` cut
`0.01 / 12` at 28 decimal places, got a product just below 0.125 and rounded it to 0.12.
`tests/parity/generate_decimal_fixtures.py` records
thousands of operations from Python, and `crates/core-domain/tests/decimal_parity.rs` requires the same results.
Each value keeps the exponent Python's `Decimal` gives it: a parsed `1.50` keeps
its trailing zero, a sum takes the smaller exponent of its operands (also when it is zero, `1.50 - 1.50` is `0.00`),
a product the sum of theirs, an exact quotient the ideal one where its digits allow (`10 / 0.5` is `2E+1`), and a
zero result is clamped between `Etiny` and `Emax` as libmpdec clamps it. `Display` therefore writes what Python's
`str(Dezimal)` (`f"{value:f}"`) writes, which the repositories store, and `to_scientific_string` what `str(Decimal)`
writes; since slice P8c the decimal fixtures compare that text exactly, not only the value. A text of more than 38
digits keeps as many of its trailing zeros as fit. Its operators return a `Checked` value that carries a decimal signal (overflow, division by zero, invalid
operation) through a whole formula instead of panicking; the formula is unwrapped once with `value()`. Amounts
become `f64` only in the response types of the server, because the API carries them as JSON numbers; requests never
pass an amount through a float for arithmetic.

Amounts in requests are parsed exactly from their text. Strings follow Python's `Decimal(str)`: surrounding
whitespace, every underscore and digits of any script are accepted. JSON numbers are read from their digits, with or
without a fraction or an exponent; Python reads a JSON number with a fraction or an exponent as a float first, so
the two differ whenever that conversion changes the value, for example `9007199254740993.0`, `9007199254740993e0` or
a number with more than 17 significant digits: a recorded deviation. Amounts keep up to 38 significant digits;
a longer one is rejected rather than rounded, because rounding it could change a cent. One test reads a float on
purpose: whether a savings scenario has a `target_amount` follows Python's truth test of the JSON value, which reads
a number with a fraction or an exponent as a float, so a value that underflows to zero, such as `1e-400`, means no
target in both. The amount of a target that is kept is parsed exactly.

### Domain modules

`core-domain` ports the modules of `ferrofolio/domain` one at a time, each to a Rust module of the same name, ahead of
the routes that need them (the read paths of phase 4, slice 2, need the positions and what they are built from).

| Python module | Ported |
|---|---|
| `auto_contributions.py`, `available_sources.py`, `commodity.py`, `constants.py`, `crypto.py`, `crypto_chain.py`, `entity.py`, `forecast.py`, `position_aggregation.py`, `template.py`, `entity_account.py`, `fetch_record.py`, `gains_timeline.py`, `global_position.py`, `investment_returns.py`, `money_event.py`, `networth_timeline.py`, `native_entities.py`, `native_entity.py`, `profitability.py`, `public_key.py`, `virtual_data.py` | Completely |
| `budget.py`, `cashflow.py` | Completely (see [The cash flow](#the-cash-flow)) |
| `currency_symbols.py` | The keys of `CURRENCY_SYMBOL_MAP`, the currencies a template default may name; the template fixtures record them |
| `template_fields.py`, `template_type.py` | Completely |
| `real_estate.py` | The types of the list of properties |
| `ai.py`, `mcp.py`, `telemetry.py` | The types of the provider list, the MCP configuration (with the update request in `core-app`) and the consent |
| `calculations.py`, `loan_calculator.py` | The types of the calculators |
| `dezimal.py` | See above; `round(value, n)` is `Dezimal::round` for nonnegative `n` (Python also rounds to tens with a negative `n`), `f"{value:.2f}"` is `Dezimal::to_fixed` |
| `earnings_expenses.py` | `FlowFrequency` |
| `exchange_rate.py`, `euribor.py` | Completely |
| `instrument.py`, `instrument_history.py`, `instrument_issuer.py` | Completely (in `instrument` and `instrument_issuer`) |
| `external_integration.py` | The enums, `ExternalIntegrationPayload`, `EnabledExternalIntegrations`, `ExternalIntegration` with its family, the payload schemas and optional fields |
| `external_entity.py` | The enums, `ExternalEntity` (its `Debug` output leaves out the payload), `EXTERNAL_ENTITY_FEATURES`, `EXTERNAL_ENTITY_TRANSACTION_KINDS` |
| `historic.py` | `HistoricSortBy`, `HistoricTxDeletion`, `HistoricState`, `SortOrder`, the entries of factoring and real estate crowdfunding, `HistoricQueryRequest` |
| `transactions.py` | `TxType`, `LabelOrigin`, the sort enums, the transactions of every product type the repository writes with their labels and transfer pairs, `TransactionQueryRequest`, `AccountTxSelection`, `normalize_iban`, `is_valid_iban_format` |
| `labeling.py` | The types, the validation of labels and rules, the matching of conditions, `candidate_selection`, `normalize_text_values`; a `REGEX` condition is compiled and matched by Python's `re` only (`NeedsPython`) |
| `settlement.py` | Completely (`match_settlements`) |
| `transfer_pairing.py` | `match_transfers` where the pairing is forced: every transaction has at most one candidate. Python's minimum-cost matching with `difflib.SequenceMatcher` for two or more candidates is left to it (`NeedsPython`) |

The port follows Python's types:

- A `(str, Enum)` class becomes an enum declared with `str_enum!`, which gives it the values of the Python members in
  their order (`ALL`, `as_str`, `from_value`, the trait `StrEnum`) and orders members by value, as Python does.
- A dataclass becomes a struct with the same fields, `type` written as `r#type`. `Optional` becomes `Option`, `int`
  becomes `i64`, `UUID` becomes `uuid::Uuid` (re-exported as `core_domain::Uuid`), `date` becomes jiff's civil
  `Date`, and `datetime` becomes `core_domain::datetime::DateTime`, which is naive or aware like a Python `datetime`
  read from the database with `fromisoformat`, and compares as Python does. A `dict` becomes an `IndexMap`, which
  keeps the order of insertion as a Python `dict` does and, like it, compares regardless of order.
- `ExternalIntegrationPayload`, a `dict[str, str]` of credentials in Python, is a map whose `Debug` output shows the
  keys only, so that no credential reaches a log through a type that holds it.
- Values are written as struct literals. A Python default that is not the default of the Rust type (`None`,
  `False`, zero, an empty string or list, or the variant an enum marks `#[default]`, such as `DataSource::Real`)
  comes from a `new` constructor that takes the required fields.
- `__post_init__` becomes a `post_init` method that takes the struct as written and returns it with the derived
  fields, or the error Python raises (`MissingFieldsError` or a decimal signal). `BaseData`, the base class of the
  positions, is not ported: its only method, `from_dict`, is called nowhere. `Crowdlending.distribution` and
  `entries`, a `dict` and a `list` without types that no domain logic reads, hold their JSON text, but compare by
  parsed value, so object keys in a different order compare equal as in Python.
- `Account`'s `Debug` output leaves out the IBAN, which must not reach a log.
- The native entities of `native_entities.py` are constants: their structs hold `'static` data (`credentials_template`
  as pairs in Python's order) and give the `Entity` part with `entity()`. `NATIVE_ENTITIES` is an enum per Python
  class, so that the list of entities knows which fields each contributes. The domain fixtures record `asdict` of
  every native entity, which Rust must reproduce field for field.
- Nothing in the domain reads the clock: where Python calls `datetime.now()`, the Rust function takes the time as a
  parameter, such as the `today` of `annualized_profitability` and of the `post_init` of factoring, real estate
  crowdfunding and deposits. `settings.rs` uses serde to write the shape Python stores; the other modules leave
  mapping to rows and to JSON to `infra-db` and `server`.

Four differences are known. `compute_loan_hash` and `compute_investment_hash` read the amount like `Dezimal(str)`,
which in Rust rejects `NaN`, infinities and more than 38 significant digits; Python hashes them. An amount whose
exponent is beyond one million is refused before the hash writes it in plain text, where Python would try to
allocate the whole expansion; none of the recorded cases uses one. A crypto fetch merge that overflows leaves
Python's left operand partly updated from before the error, while Rust consumes its operands and exposes no partial
result, so callers must not rely on that state. And `crypto_rate_key` changes the case of a symbol or contract address
with the standard library of each language, and Rust 1.100 knows Unicode 18 while Python 3.15 knows Unicode 17, so
the 41 letters that gained a case mapping in Unicode 18 change case in Rust and stay as they are in Python. No ticker
symbol or hex address contains them.

`tests/parity/generate_domain_enum_fixtures.py` writes `domain_enums.json`, every enum of the ported modules with its
values in order (for a completely ported module every enum it defines, so a new one makes `--check` fail), and
`domain_cases.json`, inputs and Python's outputs for the functions the generator has cases for, with a fixed date
where Python reads the clock; `crates/core-domain/tests/domain_parity.rs` requires Rust to have the same enums and
compute the same outputs of those cases. Not every function with logic has a case, for example the date a
`GlobalPosition` takes when none is supplied; CI checks only what the generator records. It runs with `--check`.

## Ported routes

These routes are served by Rust; every other route under `/api/v1` is forwarded to Python. The progress of the port
is tracked in [#91](https://github.com/ferrofolio/ferrofolio/issues/91), which a pull request that ports a route
updates together with this table.

| Route | Python origin | Since |
|---|---|---|
| `POST /api/v1/calculation/loan` | `routes/calculate_loan.py`, `calculations/loan_calculator.py` | Calculators (phase 4, slice 8, pulled forward) |
| `POST /api/v1/calculations/savings` | `routes/calculate_savings.py`, `use_cases/calculate_savings.py` | Calculators |
| `GET /api/v1/settings` | `routes/get_settings.py`, `use_cases/get_settings.py`, `repository/settings` | Status, login, settings (phase 4, slice 1); reads the database |
| `POST /api/v1/settings` | `routes/update_settings.py`, `use_cases/update_settings.py`, `repository/settings` | First writes (slice P5); passes on sections pydantic rejects and stored sections serde_json does not read |
| `POST /api/v1/labels` | `routes/create_label.py`, `use_cases/create_label.py`, `mappers/labeling_mapper.py` | First writes (slice P5) |
| `PUT /api/v1/labels/<label_id>` | `routes/update_label.py`, `use_cases/update_label.py` | First writes (slice P5) |
| `DELETE /api/v1/labels/<label_id>` | `routes/delete_label.py`, `use_cases/delete_label.py` | First writes (slice P5); passes on rules stored in forms Python reads with coercions |
| `POST /api/v1/labeling/rules` | `routes/create_labeling_rule.py`, `use_cases/create_labeling_rule.py`, `labeling/transaction_labeler_adapter.py` (`apply_rule`) | First writes (slice P5); passes on `REGEX` conditions, ambiguous transfers and values Python reads with `int()`, `Decimal` or `str()` |
| `PUT /api/v1/labeling/rules/<rule_id>` | `routes/update_labeling_rule.py`, `use_cases/update_labeling_rule.py` | First writes (slice P5); as above |
| `DELETE /api/v1/labeling/rules/<rule_id>` | `routes/delete_labeling_rule.py`, `use_cases/delete_labeling_rule.py` | First writes (slice P5) |
| `POST /api/v1/labeling/rules/preview` | `routes/preview_labeling_rule.py`, `use_cases/preview_labeling_rule.py` | First writes (slice P5); reads only; passes on `REGEX` conditions |
| `POST /api/v1/labeling/relabel` | `routes/relabel_transactions.py`, `use_cases/relabel_transactions.py`, `labeling/transaction_labeler_adapter.py` (`classify`) | First writes (slice P5); passes on `include_external` (an AI provider, P11), `REGEX` conditions, ambiguous transfers and times Python cannot compare |
| `PUT /api/v1/transactions/<tx_id>/labels` | `routes/update_transaction_labels.py`, `use_cases/update_transaction_labels.py` | First writes (slice P5); as the relabeling |
| `POST /api/v1/cashflow/recurring/ignored` | `routes/ignore_recurring_movement.py`, `use_cases/ignore_recurring_movement.py` | First writes (slice P5); since P8c also amounts with trailing zeros (`12.50`), which `Dezimal` keeps as Python does |
| `DELETE /api/v1/cashflow/recurring/ignored/<ignored_id>` | `routes/restore_recurring_movement.py`, `use_cases/restore_recurring_movement.py` | First writes (slice P5) |
| `GET /api/v1/labels` | `routes/get_labels.py`, `use_cases/get_labels.py`, `repository/labeling/label_repository.py` | Read paths (phase 4, slice 2); reads the database |
| `GET /api/v1/labeling/rules` | `routes/get_labeling_rules.py`, `use_cases/get_labeling_rules.py`, `repository/labeling/labeling_rule_repository.py` | Read paths (phase 4, slice 2); reads the database, passes unusual stored conditions on |
| `GET /api/v1/flows/periodic` | `routes/get_periodic_flows.py`, `use_cases/get_periodic_flows.py`, `repository/earnings_expenses/periodic_flow_repository.py` | Read paths (phase 4, slice 2); reads the database, passes unusual stored values on |
| `GET /api/v1/flows/pending` | `routes/get_pending_flows.py`, `use_cases/query_pending_flows.py`, `repository/earnings_expenses/pending_flow_repository.py` | Read paths (phase 4, slice 2); reads the database, passes unusual stored values and pages beyond `i64` on |
| `GET /api/v1/contributions` | `routes/contributions.py`, `use_cases/get_contributions.py`, `repository/auto_contributions/auto_contributions_repository.py` | Read paths (phase 4, slice 2); reads the database, passes unusual stored values and entity ids pydantic rejects on |
| `GET /api/v1/positions` | `routes/positions.py`, `use_cases/get_position.py`, `repository/position/position_repository.py`, `repository/crypto/crypto_wallet_repository.py`, `repository/entity/entity_repository.py` | Read paths (phase 4, slice 2); reads the database and the clock, passes unusual stored values and entity ids pydantic rejects on |
| `GET /api/v1/entities` | `routes/get_available_sources.py`, `use_cases/get_available_entities.py`, the repositories of entities, logins, entity accounts, external entities, integrations, wallets, last fetches and virtual imports | Read paths (phase 4, slice 2); reads the database and the clock, never the credentials; passes unusual stored values on |
| `GET /api/v1/integrations` | `routes/get_external_integrations.py`, `use_cases/get_external_integrations.py`, `repository/external_integration/external_integration_repository.py` | Read paths (phase 4, slice 2); reads the database, not the payloads; passes an integration without a payload schema on |
| `GET /api/v1/transactions` | `routes/transactions.py`, `use_cases/get_transactions.py`, `repository/transaction/transaction_repository.py`, `repository/labeling/common.py` | Read paths (phase 4, slice 2); reads the database; passes on unusual stored values and parameters Python fails on |
| `GET /api/v1/historic` | `routes/historic.py`, `use_cases/get_historic.py`, `repository/historic/historic_repository.py` | Read paths (phase 4, slice 2); reads the database; passes on unusual stored values and a `page` or `limit` Python fails on |
| `GET /api/v1/events` | `routes/get_money_events.py`, `use_cases/get_money_events.py` and the repositories of contributions, flows and positions | Read paths (phase 4, slice 2); reads the database and the clock; passes on unusual stored values and dates beyond the calendar |
| `GET /api/v1/cashflow` | `routes/cashflow_summary.py`, `use_cases/get_cashflow_summary.py`, `domain/cashflow.py`, `domain/budget.py` | Read paths (slice P3); reads the database; converts with the server's exchange rates since P8a; passes on unusual stored values |
| `GET /api/v1/cashflow/recurring` | `routes/recurring_movements.py`, `use_cases/get_recurring_movements.py`, `repository/cashflow/ignored_recurring_movement_repository.py` | Read paths (slice P3); reads the database and the clock; converts with the server's exchange rates since P8a; passes on unusual stored values |
| `GET /api/v1/real-estate` | `routes/list_real_estate.py`, `use_cases/list_real_estate.py`, `repository/real_estate/real_estate_repository.py`, `get_loans_by_hash` of the positions | Read paths (slice P3); reads the database and the clock; passes on unusual stored values |
| `GET /api/v1/templates` | `routes/get_templates.py`, `use_cases/get_templates.py`, `domain/template.py`, `repository/templates/template_repository.py` | Read paths (slice P3); reads the database; passes on unusual stored values. Since P7 the default of a field several products define is the first product's in a documented order, in Python too |
| `GET /api/v1/templates/fields` | `routes/get_template_fields_route.py`, `domain/template_fields.py` | Read paths (slice P3); a static table, guarded like the routes that read the database |
| `GET /api/v1/mcp/config` | `routes/get_mcp_config.py`, `repository/mcp/mcp_config_repository.py`, `mcp/tool_catalog.py` | Read paths (slice P3); reads the database; returns the token as Python does, never logs it |
| `GET /api/v1/telemetry/consent` | `routes/get_telemetry_consent.py`, `telemetry/file_telemetry_consent.py` | Read paths (slice P3); reads `telemetry.json` in the data directory, never writes it; passes on what Python would write |
| `GET /api/v1/ai/providers` | `routes/get_ai_providers.py`, `use_cases/get_ai_providers.py`, `client/ai/ai_model_presets.py` | Read paths (slice P3); reads the database (whether a provider has a payload), no network |
| `GET /api/v1/networth-timeline` | `routes/networth_timeline.py`, `use_cases/get_networth_timeline.py`, `repository/networth_timeline`, `repository/real_estate` | Timelines (slice P4); answers `no_calculation` requests from the stored points and the properties, converted with the server's exchange rates since P8a; since P8c computes and stores the points of the other requests first; passes on unusual stored values |
| `GET /api/v1/gains-timeline` | `routes/gains_timeline.py`, `use_cases/get_gains_timeline.py`, `repository/gains_timeline`, `repository/instrument_history` | Timelines (slice P4); reads the database and the clock; converts with the server's exchange rates and revalues commodities with the historic metal prices of `METAL_RATES_URL` since P8a; prices replayed stocks and funds with the instrument providers and caches them in the database since P8b; passes on unusual stored values |
| `POST /api/v1/flows/periodic` | `routes/save_periodic_flow.py`, `use_cases/save_periodic_flow.py`, `repository/earnings_expenses/periodic_flow_repository.py` | Manual data (slice P6); passes on values pydantic coerces or rejects |
| `PUT /api/v1/flows/periodic` | `routes/update_periodic_flow.py`, `use_cases/update_periodic_flow.py` | Manual data (slice P6); as above |
| `DELETE /api/v1/flows/periodic/<flow_id>` | `routes/delete_periodic_flow.py`, `use_cases/delete_periodic_flow.py` | Manual data (slice P6) |
| `POST /api/v1/flows/pending` | `routes/save_pending_flow.py`, `use_cases/save_pending_flow.py`, `repository/earnings_expenses/pending_flow_repository.py` | Manual data (slice P6); reads the clock; passes on values pydantic coerces or rejects |
| `PUT /api/v1/flows/pending` | `routes/update_pending_flow.py`, `use_cases/update_pending_flow.py` | Manual data (slice P6); reads the clock; as above, and stored times pydantic reads with coercions |
| `DELETE /api/v1/flows/pending/<flow_id>` | `routes/delete_pending_flow.py`, `use_cases/delete_pending_flow.py` | Manual data (slice P6) |
| `PUT /api/v1/crypto-wallet` | `routes/update_crypto_wallet.py`, `use_cases/update_crypto_wallet.py`, `repository/crypto/crypto_wallet_repository.py` | Manual data (slice P6); passes on a name that is not a string |
| `DELETE /api/v1/crypto-wallet/<wallet_connection_id>` | `routes/delete_crypto_wallet.py`, `use_cases/delete_crypto_wallet.py` | Manual data (slice P6); since P8c also saves the positions that name the wallet again without it |
| `POST /api/v1/data/manual/contributions` | `routes/update_contributions.py`, `use_cases/update_contributions.py`, `repository/auto_contributions`, `repository/virtual` | Manual data (slice P6); reads the clock; passes on values pydantic coerces or rejects. Since P7 a contribution without a target name is saved, in Python too (it failed with `500`) |
| `DELETE /api/v1/data/manual/transactions/<tx_id>` | `routes/delete_manual_transaction.py`, `use_cases/delete_manual_transaction.py`, `use_cases/manual_transaction_common.py` | Manual data (slice P6); reads the clock |
| `DELETE /api/v1/historic/<entry_id>` | `routes/delete_manual_historic_entry.py`, `use_cases/delete_manual_historic_entry.py`, `repository/historic/historic_repository.py` | Manual data (slice P6); reads the clock |
| `DELETE /api/v1/real-estate/<real_estate_id>` | `routes/delete_real_estate.py`, `use_cases/delete_real_estate.py`, `repository/real_estate/real_estate_repository.py`, `file_storage/local_file_storage.py` | Manual data (slice P6); deletes the photo from the uploaded files; passes on a photo URL Rust does not resolve exactly as Python does and a flag pydantic coerces |
| `POST /api/v1/forecast` | `routes/forecast.py`, `use_cases/forecast.py`, `domain/position_aggregation.py` and the repositories of positions, contributions, flows, properties and entities | Forecast, templates, MCP (slice P7); reads the database and the clock, needs no exchange rate; passes on what Python fails on (date arithmetic beyond the calendar, decimal signals, values pydantic reads) |
| `POST /api/v1/templates` | `routes/create_template.py`, `mappers/template_mapper.py`, `use_cases/create_template.py`, `domain/template.py` | Slice P7; passes on values pydantic coerces or rejects, defaults that are lists or dicts and defaults whose validation needs Python's `Decimal` or Unicode tables |
| `PUT /api/v1/templates` | `routes/update_template.py`, `use_cases/update_template.py` | Slice P7; as above, and an id that is not a string |
| `DELETE /api/v1/templates/<template_id>` | `routes/delete_template.py`, `use_cases/delete_template.py` | Slice P7 |
| `PUT /api/v1/mcp/config` | `routes/update_mcp_config.py`, `use_cases/update_mcp_config.py`, `repository/mcp/mcp_config_repository.py` | Slice P7; a new token from the operating system's CSPRNG, never logged; writes without recording a change of the data, as Python does |
| `POST /api/v1/mcp/config/token` | `routes/regenerate_mcp_token.py`, `use_cases/regenerate_mcp_token.py` | Slice P7; as above |
| `GET /api/v1/exchange-rates` | `routes/exchange_rates.py`, `use_cases/get_exchange_rates.py`, `client/rates`, `file_storage/exchange_rate_file_storage.py` | Market data (slice P8a); fetches from the providers and refreshes as Python does (see [Market data](#market-data)), `cached` reads the matrix without a refresh; reads the crypto assets of the positions before a refresh and passes the request on where it cannot read them as Python does |
| `GET /api/v1/rates/euribor` | `routes/get_euribor_rates.py`, `use_cases/get_euribor_rates.py`, `client/interests/ecb_client.py` | Market data (slice P8a); fetches from the ECB, cached for a day; a failure of the ECB is `500 UNEXPECTED_ERROR` as in Python |
| `GET /api/v1/assets/instruments` | `routes/instruments.py`, `use_cases/get_instruments.py`, `client/instrument` | Instruments (slice P8b); asks the providers in Python's order with its caches (see [Instruments and crypto assets](#instruments-and-crypto-assets)); no database |
| `GET /api/v1/assets/instruments/details` | `routes/instrument_details.py`, `use_cases/get_instrument_info.py`, `domain/instrument_issuer.py` | Instruments (slice P8b); as above, the issuer from the name |
| `GET /api/v1/assets/crypto` | `routes/search_crypto_assets.py`, `use_cases/search_crypto_assets.py`, `client/rates/crypto` | Instruments (slice P8b); CoinGecko's coin list and platforms, the CoinMarketCap dataset where CoinGecko has nothing; passes on a `page` or `limit` beyond 64 bits |
| `GET /api/v1/assets/crypto/<asset_id>` | `routes/get_crypto_asset_details.py`, `use_cases/get_crypto_asset_details.py` | Instruments (slice P8b); CoinGecko's coin, the native entities of its chains, and the entities the database names after a platform; passes on where Rust has no database for the request |
| `POST /api/v1/data/manual/positions` | `routes/update_position.py`, `mappers/manual_position_mapper.py`, `use_cases/update_position.py`, `manual_position_snapshot.py`, `manual_historic_common.py` | Whole positions (slice P8c); reads the clock and, for a crypto asset not registered, CoinGecko; passes on values pydantic or `Decimal` read with their own coercions or messages and what Python answers with `500` |
| `POST /api/v1/data/manual/investments/settle` | `routes/settle_manual_investment.py`, `use_cases/settle_manual_investment.py` | Whole positions (slice P8c); reads the clock |
| `POST /api/v1/data/manual/investments/amortize` | `routes/partial_amortize_manual_investment.py`, `use_cases/partial_amortize_manual_investment.py` | Whole positions (slice P8c); reads the clock |
| `POST /api/v1/historic/<entry_id>/unsettle` | `routes/unsettle_manual_investment.py`, `use_cases/unsettle_manual_investment.py` | Whole positions (slice P8c); reads the clock |
| `POST /api/v1/flows/pending/settle` | `routes/settle_pending_flow.py`, `use_cases/settle_pending_flow.py` | Whole positions (slice P8c); converts with the fiat rates of `ExchangeRateClient` where the currencies differ |
| `POST /api/v1/commodities` | `routes/save_commodities.py`, `use_cases/save_commodities.py` | Whole positions (slice P8c); the metal prices and fiat rates of the shared clients; a provider that fails passes the request on |
| `POST /api/v1/data/manual/positions/update-quotes` | `routes/update_tracked_quotes.py`, `use_cases/update_tracked_quotes.py` | Whole positions (slice P8c); the instrument providers' quotes, the fiat rates and the stored rates; at most every eight hours |
| `POST /api/v1/data/manual/positions/update-loans` | `routes/update_tracked_loans.py`, `use_cases/update_tracked_loans.py` | Whole positions (slice P8c); the loan calculator; at most every eighteen hours |

A path with a `<name>` segment is written as Python's rule; Rust matches it on the decoded path as Werkzeug's
default converter does (one segment, not empty) and hands the decoded value to the handler (`app::PathParams`).
68 routes are ported. The list in code is `PORTED_ROUTES` in `crates/server/src/app.rs`; `crates/server/ported_routes.json` repeats it for
`tests/unit/infrastructure/controller/test_ported_routes.py`, which checks that Python still declares every ported
route, and a Rust test keeps the two lists equal. Other methods on these paths, in particular CORS preflight
requests, still go to Python, which keeps the routes until the cutover. Python decodes percent-escapes in the path,
collapses leading slashes and ignores the case of the method before routing, so Rust serves a ported route also when
it is spelled `/api/v1/calculation/%6Coan`, `//api/v1/calculation/loan`, `/%2Fapi/v1/calculation/loan` or with a
lowercase `post`, with the same limits; requests it forwards keep the method and path as the client sent them. Responses of ported routes carry the CORS headers quart-cors would add.

Calculations and reads of the database run on the blocking thread pool, at most one per core; further requests wait
up to 30 seconds and are then refused with `503 SERVER_BUSY` and `Retry-After: 5`. Within the input limits the slowest request found, 50
savings scenarios solving a 200-year retirement at a negative performance, holds its core for about four seconds. A
request body of a
ported route may have at most 1 MiB (a deviation: Python accepts 50 MB). Bodies count against a budget of 64 MiB
while they are read and decoded, so that waiting requests cannot hold an unbounded amount of memory; a body without
`Content-Length` counts with the largest size. One deadline of 60 seconds covers the wait for the budget and the
read. On shutdown, calculations still running get half a second after the server has stopped.

Startup keeps Python's behaviour of refusing connections until the backend is ready: the public address is bound
first but listens only then. Two servers started at the same time on the same address can therefore both start
their backend before the second fails to listen, as two Python servers could before; separate containers do not
share addresses.

## Routes that read the database

A route that reads the user's database follows the layers of the Python backend: the repository in `infra-db`
borrows the `Database` for one request and implements a port of `core-app` (the settings: `SettingsRepository`
implements `ConfigPort`), the use case borrows the port (`GetSettings`), and the route in `server` hands both to
`routes::database::serve`. The route first reads its parameters, as the Python route does before it touches the
database, and may answer from them alone, for example `400` for an unknown settings section. The work on the database
then runs on the blocking pool once a permit is free, through `Sessions::with_database`, which fails at once while a
request that replaces or rekeys the database is with Python (`Replacing`) and while Rust has no database open
(`Locked`), and opens the database again when its file was replaced.

Until the cutover Python stays the authority on whether the data is unlocked. It locks and unlocks the data without a
request Rust sees, when a change of the password fails, and Rust can have no database open while Python
has, after a logout that raced a login, while a request replaces the database, or when Rust could not open it. Such a
route therefore asks Python before it reads, with API sessions too: `GET /api/v1/status` with the `Authorization` the
request would reach Python with, the backend token of a valid session or, without API sessions, the client's own
header. Python reports `UNLOCKED` exactly when its data is unlocked and the request authorised.

| Rust's sessions | Python's status for the request | Rust's database | Answer |
|---|---|---|---|
| A valid session, or API sessions off | `UNLOCKED` | Readable | Rust answers from its database |
| A valid session, or API sessions off | `UNLOCKED` | `Locked`, `Replacing` or failing to open | Passed on to Python |
| A valid session, or API sessions off | Anything else: locked, also on its own after a failed change of the password, or the request not authorised | Not read | Passed on to Python |
| API sessions on, no valid session | Not asked | Not read | Passed on to Python |
| | No answer, or no readable status | Not read | `502 BACKEND_UNAVAILABLE`, `504 BACKEND_TIMEOUT` after 30 seconds |

A request passed on reaches Python as every forwarded request does, with the backend token of a valid session, so
Python answers as it always has: with its data, with `401 NOT_LOGGED` while its data is locked (also `400` first for
an invalid parameter, as its route reads the parameters before the database), or with `401` from its session guard.
Rust thus never answers with data Python would not give, nor as locked where Python would answer with data. The
check costs one request to Python on the loopback interface per request. A logout that races a read is ordered after
it, as in Python, where a read that has started finishes too.

A route may also pass a request on after it has read the database, when it finds a value stored in a form that
Python's own writer does not produce and that Python reads only through its coercions (`ReadError::Unreadable` in
`core-app`, `Reply::PassOn` in the server). The labeling rules store their conditions as JSON, which Python reads with
`json.loads`, `Dezimal`, `date.fromisoformat` and pydantic in lax mode: `"3"` or `3.0` as a day of the month becomes
`3`, `"20260101"` a date, an integer an amount. Rust reads exactly the forms `serialize_conditions` writes, falsy
values as Python's truth tests read them, unknown keys ignored, and leaves every other form to Python, which answers
from the same data as it always has: with the rule, or with `500` where it fails. Rust therefore needs no copy of
those coercions and never answers where Python would not. The pass-on is logged with the field, never with the stored
value.

The periodic flows are columns, which Python maps into a pydantic dataclass that reads `"true"` as a flag and a
number as an amount. Rust reads the forms `PeriodicFlowRepository.save` stores (a flag as `0`
or `1`, a date as `YYYY-MM-DD`, an amount as the text of a `Dezimal`), reads the alternate forms the parity fixtures
record as "other" (such as braced UUIDs and `" 1_000.5 "`), and passes the remaining forms on. It computes each
flow's next date with the server's clock, as `date.today()` does in Python, and passes the request on where Python's
date arithmetic leaves the range of `date`, which Python answers with `500`. The query has no `ORDER BY`, as in
Python, so Rust sends the same statement and gets the flows in the same order.

The contributions are read the same way. The repository applies the same filters as the Python query, with bound parameters for the entity ids; rows in a form its writer does not produce go to Python. The `entity` filter is read as pydantic reads a `UUID` (`pyuuid::parse_pydantic`) and bound as `str(UUID)`, as Python binds it, so an id in upper case or in braces finds the stored one. The route passes an id pydantic rejects on, because the validation happens when the query object is built, before the database is read, and Python answers it with `500`. The next date of a contribution uses the server's clock, as `date.today()` does in Python, and a contribution whose date arithmetic leaves the range of `date` is passed on.

The positions are read with Python's queries, word for word, so that SQLite returns the rows in the same order: the
latest real position of each entity and account (not of a deleted account, not of a disabled entity), then the
positions of the last import of virtual data, each with its products, keyed by `str(entity.id)`. Each column is read
as Python's repository reads it (`infra-db/src/columns.rs`): `UUID(...)` with `pyuuid::parse`, `Dezimal(...)` with
`from_python_str`, `datetime.fromisoformat` with the port of CPython's parser, `bool(...)` with Python's truth value,
and the truth tests of `x if x else None` as Python applies them. A value Python reads but Rust would read differently
(a `date.fromisoformat` form other than `YYYY-MM-DD`, a `UUID` field pydantic reads from a non-canonical spelling, an
integer column holding text) or fails on (an unknown enum value, JSON of the wrong shape, an amount a float cannot
hold, which Python writes as `NaN` or `Infinity`) is passed on. The crowdlending distribution is untyped JSON read as
`json.loads` reads it: integers stay exact, a number with a fraction or an exponent becomes a float. The
profitability of factoring and real estate crowdfunding and the next payment date of a loan without one stored use the
server's clock, as Python's `datetime.now()` and `date.today()` do. The `entity` filter is read as pydantic reads a
`UUID` (`pyuuid::parse_pydantic`: hyphenated in either case, in braces, after `urn:uuid:`, or 32 hex digits); an id it
rejects is passed on, since Python answers it with `500` before it reads the database. Other parameters are ignored,
as in Python.

The list of entities reads the logins without their credentials (Rust selects every column of `entity_credentials`
but `credentials`), compares their expiration with the server's clock (a naive expiration, which Python cannot compare,
is passed on), and checks the payloads of the entity providers as Python reads them, without returning or logging them.
`fetchable` follows the fetchers `server.py` sets up (`routes::entities::FETCHERS`). An entity of a listed type that is
neither native, manual nor linked through a provider, to which Python gives no features and fails with `500`, is passed
on. The integrations report `available` for the clients `server.py` sets up; the Claude agent only outside a container
(`FERROFOLIO_CONTAINER`, `/.dockerenv`, the init process's cgroup, as `running_in_container()` decides) or with
`FERROFOLIO_CLAUDE_CLI_PATH`, which Rust reads from the same environment when it starts. Neither route depends on a
feature flag: `TR_V2_AUTH_API` changes only how Trade Republic logs in.

The pending flows are read the same way. The time of the last status change is read only in the form
`datetime.isoformat()` writes it and gives back unchanged, with an offset of whole minutes; pydantic reads other
forms, such as `Z`, a space as the separator, `.000000` or a number of seconds, to a time that `isoformat()` writes
differently, so Rust passes them on. The query is read as `request.args` reads it: an unknown status, type, sort field
or order fails with Python's message in Python's order, and `page` and `limit` follow `int()`, which strips Unicode
whitespace but keeps the separators U+001C to U+001F, accepts digits of any script and falls back to none for
anything else. Paging follows Python's slices, also for a zero or negative page or limit; a `page` or `limit` outside
`i64`, which Python holds exactly, is passed on, and so are statistics whose sum a float cannot hold, which Python
writes as `Infinity`.

The transactions are read with Python's query, word for word, with the conditions in Python's order and the same
bound values, so that SQLite returns the same page in the same order; each account transaction gets its labels and
transfer pair as `_hydrate_labels` adds them, looked up by `str(UUID)` in chunks of 500. The query is read in the
route's order: `page` and `limit` with `int()`; the historic entry and the labels with `uuid.UUID`, which answer `400`
with Python's message; then the entities, product types, transaction types and dates as pydantic reads them when it
builds `TransactionQueryRequest`. Whatever Python fails on before it reads the database (a value `int()` or pydantic
rejects, an empty historic entry, an offset beyond 64 bits) is passed on, so Rust needs no copy of those messages.
Rust reads a date in the forms pydantic reads the same way (`pycompat::pydantic_datetime`: `YYYY-MM-DD`, or with
`T`, `t`, a space or `_` and a time with up to six fraction digits and an offset) and passes every other form on,
such as a number of seconds since 1970, which pydantic also reads; a `to_date` of ten characters becomes the last
microsecond of its day first, as in Python. The route sets no sort: Python ignores `sort_by` and `sort_order` here and
always sorts by date, newest first, then by id. The search is stripped and cut to 100 characters as Python does, and
matched with the same GLOB pattern: each character becomes the class of characters Python counts as the same letter,
from `unicodedata` and the case mappings of Python's Unicode database, which `tests/parity/generate_unicode_tables.py`
generates into `infra-db/src/glob.rs` with the backend's own `_glob_char`.

The history is read with Python's query, and its related transactions with Python's second query, keyed by the
stored id of the entry, as Python keys them. The limit and offset are bound as text, as Python binds `str(limit)`.
The route reads the entities with `uuid.UUID` and the product types, the sort field and the order by value, each
answering `400` with Python's message in Python's order; `page` and `limit` follow `int()`, whose failure Python
answers with `500` and Rust passes on. An extended maturity reaches pydantic as stored text, so Rust reads only the
form `date.isoformat()` writes and passes the others on.

The money events join the contributions, the periodic flows and the active pending flows, each read as their own
routes read them, and the maturities of the latest real estate crowdfunding, factoring and deposit positions, read as
the positions route reads them. Python reads those positions with `get_last_grouped_by_entity`, which adds the
positions of an entity together; for these products that only joins their entries, the real positions' first, so
Rust takes the entries of each entity's positions in order. The next dates, the maturities that have not passed and
the profitability count from the server's clock, as `date.today()` does in Python, and each date of a contribution or
flow is stepped from the previous one, so a day clamped to the end of a short month stays clamped. The events are
sorted by date, type and name with a stable sort, as in Python. A date that leaves the calendar while stepping, which
Python answers with `500`, is passed on. The range is read with `date.fromisoformat`; a missing, empty, invalid or
reversed range is answered with `400` and Python's message. Neither limits the range: a daily flow over thousands of
years yields millions of events in both.

### The cash flow

The cash flow, the recurring movements and the budget convert every amount into the requested currency with the
stored exchange rates, `rates[currency][source]` (`RateConverter`, Python's `rate_converter`): an amount in the
requested currency, compared after `str.upper()`, stays as it is; another is divided by its rate, and an amount
without a rate, or with a rate of zero, is left out as in Python (not counted in the cash flow, counted as a missing
conversion that makes the budget incomplete, a recurring movement without a monthly amount). Since slice P8a the
rates are the server's own (see [Market data](#market-data)). A currency, granularity or type beyond ASCII, which
Python upper-cases with its Unicode tables, is passed on. The transactions are read with Python's
selection, word for word; the budget only without an entity filter, as in Python.

`counterparty_key` normalizes names as `normalize_text` of the labeling does (NFKD without combining marks, then
`casefold`) and removes digits and what `\w` and `\s` of Python's `re` do not match. Both work character by
character, so `tests/parity/generate_unicode_tables.py` generates what Python makes of every character it changes,
and the characters of `\w`, into `core-domain/src/python_text.rs`; Hangul syllables use their formula. The fixtures
record the keys of more than a thousand texts from across Unicode. The labels a recurring movement keeps are counted
from a Python `set` of each payment's labels, so their order among equal counts is the order CPython iterates that
set; `cashflow::python_set_order` reproduces it from `hash(uuid.int)` and the table's probing, recorded for many
label lists.

The templates: `get_effective_field` takes the distinct definitions of a field in the products the template covers in
the order of `TEMPLATE_FIELD_MATRIX`, the order in which `ALL_TEMPLATE_FIELDS` lists the products, whatever order the
template names them in; where they differ, the first gives the default and the order of the alternatives (`type` of
every position product defaults to `CHECKING`, the account's). Python took them from a `set` in the hash order of its
process until slice P7 fixed the order in Python and Rust together (`tests/unit/domain/test_template.py` runs it
under several hash seeds). `Dezimal` has no `__bool__`, so the field list shows a default of zero, as
Python does. The MCP tool catalog is what Python's MCP server registers at startup; Rust holds the same table, and the
fixtures make a tool added in Python fail `--check`. The telemetry consent lives in `telemetry.json` in the data
directory: Rust answers only when the file holds a consent with an install id that Python reads the same way, and
passes on every request after which Python would write the file (missing, not JSON, no install id). `POST
/api/v1/telemetry/consent` stays with Python: its error reporter keeps the consent in memory and the Sentry SDK's
logging integration reports without passing through a hook that could notice a file Rust wrote, so a withdrawal made by
Rust would not stop the reporting until Python's next restart. The route moves with the error reporting. The AI providers
list the clients `server.py` sets up, the Claude agent as for the integrations, with the static presets; only
whether a provider has a payload comes from the database, and no request reaches a network.

Python reads the settings from the database on every request and keeps no copy, and Rust's connection reads
what Python has committed with every new statement (WAL mode), so a change either writes with `POST
/api/v1/settings` is read by the next `GET` in either. Times stored without an offset are
taken as local time in the server's time zone, which Rust reads from `TZ` and `/etc/localtime` as Python's C library
does; `lastUpdate`, when no section asked for has a stored time, is the time the server started, as in Python.

### The timelines

The net worth timeline is a series of stored points that Python computes from the position snapshots and writes to
`networth_timeline_points` on the request path, unless the request asks for `no_calculation` (the web app sends a
fast `no_calculation` request first and the computing one after it). Since slice P8c Rust computes too (see
[Whole positions](#whole-positions)); for both it reads the stored points up to `to_date` (no later than yesterday, as Python merges them), adds the equity of the
properties on the days a value or a linked mortgage changes, and carries both forward to the days either has, from
`from_date`. A property is valued at its purchase price and then at each valuation marked as a market value, or at
its estimated value; a mortgage linked to a loan counts from the purchase or the loan's creation, whichever is later,
with the last outstanding of each day of its snapshots, or the outstanding stored with the flow when it has none.
Currencies compare after `str.upper()`; an amount in another currency is converted with the server's stored rates
(see [Market data](#market-data)), and counts as zero without a rate, as in Python.
The parameter errors Python answers before it computes (`base_currency` missing,
a date `date.fromisoformat` rejects, a reversed range) are answered by Rust, also for a request that would compute. Python keeps the real estate series in memory for an hour, keyed by the properties but
not by the loan snapshots, so after a fetch changes a linked loan it can answer with the previous outstanding until
the hour has passed; Rust computes the series on every request (see [Known deviations](#known-deviations)).

The gains timeline replays the snapshots, investment transactions, settlements and splits of the chosen assets day by
day and answers values, cost bases, net contributions, gains, period returns, indices and the internal rate of return
of the range. `core_app::use_cases::get_gains_timeline` follows Python's use case statement by statement: Python's
dicts are `IndexMap`s so that sums of decimals run in Python's order, `id(flow)` is the index of a flow in an arena
that also holds the flows the calculation derives, and the flows Python mutates (a portfolio inherited along a switch,
an asset key carried over an ISIN change, the amount of a transfer out valued at book) are mutated there. Where
Python scans a list for every day (the price of a day, the prior value of an asset), Rust looks the value up and gets
the same result. The rate of return is searched on floats in Python, so `services::xirr` repeats it with the same
float operations, the only exception to the workspace's rule against float arithmetic; Python's `OverflowError` and
`ZeroDivisionError` there pass the request on.

Amounts in another currency than `base_currency`, compared exactly, are converted with the server's stored rates
(see [Market data](#market-data)). Commodities weighed before 12 June 2026 are revalued with the historic metal
prices of the source `METAL_RATES_URL` names, which Rust fetches and caches as Python does (twelve hours per metal;
without the variable neither has any and both compute without them); the fetch runs on the blocking thread of the
calculation, which waits for it. Since slice P8b Rust also prices the stocks and funds it replays from their
transactions (bought before their first snapshot in the loaded range) and asks for the splits where two snapshots of a
stock differ by more than its transactions explain, as `_load_replay_history` and `_load_splits` do: it reads and
writes Python's cache of prices, splits, resolved symbols, days without prices and instruments without any
(`instrument_price_history` and its sibling tables, each write a transaction of its own that leaves the data version as
it is, as Python's `tx(skip_last_update=True)`), and asks the instrument providers for the gaps, in the same order with
the same arguments (`MarketData::instrument_history`, `instrument_storage`; the function fixtures record every call).
A write that finds Python holding the lock passes the request on. The repository reads Python's queries word for word and makes each stored time aware in the server's time zone
as Python does; a stored time whose local wall time a change of the clocks skips or repeats is passed on, as Python's
comparisons then depend on `fold`. A product type without gains, which pydantic rejects with its own message, is
passed on. Python also keeps computed timelines in memory for an hour while the data version stays the same; Rust
computes every request.

## Routes that write the database

Since slice P5 Rust writes too: the settings, the labels, the labeling rules, the labels of transactions and the
ignored recurring movements; since slice P6 also manual data (see [Manual data](#manual-data)), since slice P7 the
templates and the MCP configuration (see [Templates, MCP and the forecast](#templates-mcp-and-the-forecast)). Python keeps its own connection and keeps writing every other table, and also these
whenever Rust passes a request on, so both write the same file at the same time.

- **One connection.** A login opens the user's database once (`Database::open`), for reading and writing, set up as
  Python sets up its own: SQLCipher's key, `PRAGMA foreign_keys = ON`, so that deleting a label or a rule cascades as
  in Python, and a busy timeout of `BUSY_TIMEOUT` (2 seconds). Outside a write SQLite refuses every change on it
  (`PRAGMA query_only`), so the routes that read cannot write by mistake. The connection never creates a file.
- **Transactions and locking.** A write runs in one transaction that takes SQLite's write lock up front
  (`BEGIN IMMEDIATE`, `Database::write`). Python's transactions do the same since this slice: `DBClient.tx` starts
  the outermost transaction with `BEGIN IMMEDIATE` instead of `BEGIN`. With a deferred `BEGIN`, a transaction that
  reads first and then writes fails at once with `SQLITE_BUSY_SNAPSHOT` when the other process committed in between,
  without waiting; taking the lock first makes each side wait for the other instead (Python up to its `sqlite3`
  timeout of 5 seconds). WAL mode lets both read while the other writes. When Python holds the lock for longer than
  2 seconds, during a fetch for example, Rust's write gives up without having changed anything and the request goes to
  Python, which runs it after its own transaction. Rust's transactions last milliseconds.
- **Passing on.** A route reads the body first (`routes::database::serve_body`), checks with Python that the data is
  unlocked for the request, exactly as the routes that read do, and passes the request on with its body unchanged
  whenever Rust does not reproduce Python: before the transaction for a body Python reads with its own coercions or
  error messages (`int()`, `Decimal`, `str()` of a value that is not a string, pydantic), and inside it when a step
  needs Python (`Refusal::PassOn`: a `REGEX` condition, a transfer with two candidates, times Python cannot compare,
  a stored value Rust does not read, a failed statement). Everything Rust wrote in the transaction is then rolled back,
  so Python starts from the same data.
- **What Python's caches see.** Every committed write also sets `sys_config.last_update` to the time of the change,
  as `DBClient.tx` does at the end of every outermost transaction, and only where Python commits one (an update of the
  settings that changes nothing writes nothing in either). Python keys its cache of computed gains timelines by this
  value, so a write by Rust invalidates it as one by Python does. No other in-memory state of Python is fed by these
  tables: the settings, labels, rules, transaction labels and ignored movements are read from the database on every
  request (the recurring movements are detected anew each time), the `lru_cache`s of the labeling hold only
  normalised texts and compiled patterns, and the cached real estate series and the net worth memo do not depend on
  them. No Python hook beyond `BEGIN IMMEDIATE` is needed, and no route had to stay forwarded for a cache.
- **Replacing and rekeying.** A write takes the database through `Sessions::with_database_of`, under the read half of
  the replacement lock, like a read: while a change of the password is with Python it fails at once (`Replacing`) and
  the request goes to Python; a change of the password waits until a running write has committed or rolled back
  before Python rekeys the file. While Rust holds no database (`Locked`), the request goes to Python as well.
- **Time and ids.** The repositories stamp rows with `datetime.now(tzlocal()).isoformat()` of the server's clock and
  generate ids as `uuid4()`, as Python's do.

The fixtures of these routes (`tests/parity/db_routes/writes.py`) record, for every case, Python's answer and what the
request changed in a fresh copy of its database: per table the rows added and removed, an id the database did not
hold before replaced by `<id:N>` in the order the answer names it, a new token of 43 URL-safe Base64 characters by
`<token:N>`, so that no generated token is recorded in clear, and a new aware time by `<now>`
(`harness.changes`). `crates/server/tests/parity_writes.rs` replays each case on its own fresh copy, normalises
Rust's answer and changes the same way (`common::writes`) and requires both to be Python's; a case Rust passes on
must leave the database unchanged. The labeling database (`labeling`) holds transactions for every step of the
rule-based labeling, the `settings_saved` database sections Python compares equal to a request. The fixtures of
slice P6 (`tests/parity/db_routes/manual_writes.py`) reuse the databases of the reading routes and add the manual
database (`db_routes/manual.py`): manual transactions, history entries with related transactions, an unused crypto
wallet and a manual import made on the slices' day. The routes that read the clock are recorded with it fixed at noon
of that day (`context`), which `parity_manual_writes.rs` sets as the server's clock. The fixtures of slice P7
(`db_routes/config_writes.py`, `db_routes/forecast.py`) reuse the household databases and add the `forecast` database
(fund-portfolio contributions, payouts into accounts of other currencies, a mixed-rate loan); a request body whose key
order Python keeps is recorded as `raw_body`, since the fixtures sort the keys of a `body`. The forecast is recorded
like a write, so that the test also checks that it changes nothing.

### Manual data

Slice P6 ports the writes of manual data that need no network and no whole position: the periodic and pending flows,
renaming and deleting crypto wallets, the manual contributions, and deleting manual transactions, entries of the history
and properties. The routes read their bodies field by field in Python's order and answer the first `KeyError`,
`ValueError` or `TypeError` with Python's message (`routes::flow_writes`); the domain objects are pydantic dataclasses
that validate their fields afterwards, so a value pydantic coerces or rejects (a name that is not a string, a flag that
is not a boolean, a date that is a number) passes the request on, as does a body that is not a JSON object, which
Python fails on with messages of its own.

- **The clock and the manual imports.** The manual data of every entity is recorded in one import of virtual data per
  local day (`core_app::services::manual_imports`, Python's `ManualTransactionVirtualImportHelper`): a change on the day
  of the latest manual import replaces the entity's records in it, a change on a later day starts a new import that
  carries the other records forward. The day is compared as Python compares it, `date()` of the stored time against
  today in the server's time zone. Deleting a manual transaction or the transactions of a history entry, and saving the
  contributions, update these records in the same transaction.
- **Ids.** New rows get `uuid4()` ids through the `IdGenerator` port, generated in the server, as Python's
  repositories generate them.
- **Amounts written back.** A periodic flow that a loan of a property keeps in step keeps its stored amount; Python
  writes back `str(Dezimal(stored))`, which keeps trailing zeros (`12.50`), and so does Rust's `Dezimal` since slice
  P8c.
- **Uploaded files.** Deleting a property deletes its photo from `static` in the data directory, as Python's
  `LocalFileStorage.delete_by_url` does, for URLs of the form `/static/<relative path>` only; Python replaces every
  `/static/` in the URL and joins `..` or an absolute path as they are, so any other URL passes the request on before
  anything is deleted. Creating and changing a property take a multipart form with an optional photo that Python
  compresses with Pillow; they stay with Python.
- **What stays with Python.** Adding and changing manual transactions (the transaction mapper and, unless disabled,
  an AI provider that labels them, P11) and creating and changing properties (multipart forms with a photo). The
  writes of whole positions moved in slice P8c (see [Whole positions](#whole-positions)).

No in-memory state of Python depends on these tables beyond the data version (`sys_config.last_update`), which every
commit sets: the flows, contributions, imports, wallets, transactions, history and properties are read from the
database on every request. Python caches the real estate series for an hour, keyed by the properties, so it notices a
deleted property.

### Templates, MCP and the forecast

Slice P7 ports the writes of the templates and of the MCP configuration and the forecast of the net worth.

- **Templates.** The body is read in the mapper's order and every `KeyError`, `ValueError` or `TypeError` is answered
  with Python's message; a value pydantic validates afterwards (a name or custom name that is not a string) or that
  `str()` would show (a feature that is a number) passes the request on. The defaults are validated against the
  effective type of their field (`validate_template_default_values` in `core-domain`, with the currencies of
  `currency_symbols.py`); a default whose check needs Python (`Decimal` of a text Rust's `Dezimal` does not hold, such
  as `NaN`, `str.upper()` beyond ASCII, `int()` of more than 4300 digits) passes on, and so does a default that is a
  list or a dict, which Python stores with its keys in the order of the request. A float default is stored as
  `json.dumps` writes `repr(float)` (`1.5`, `1e+16`).
- **MCP configuration.** The categories of a request are merged into the stored ones as `{**current, **request}`
  does, in the order of the text: serde_json sorts the keys of an object, so the order is read from the request body
  and the stored JSON once more (`core_domain::json_order`). pydantic's validation of the categories has one message
  for every failure, which Rust gives. A token is `secrets.token_urlsafe(32)`: 32 bytes of the operating system's
  CSPRNG (`getrandom`) in URL-safe Base64, returned as Python returns it and never logged; the fixtures record a new
  token as `<token:N>`, as they record new ids. Python saves the configuration with `tx(skip_last_update=True)`, so
  Rust commits without recording a change of the data (`Write::CommitUnversioned`). Python's MCP endpoint, which stays
  in Python until P12, reads the row on every request, so it sees a change once Rust has committed.
- **The forecast.** `core_app::use_cases::forecast` follows Python's use case statement by statement, with every
  `Dezimal` operation in Python's order. It needs no exchange rate: every amount stays in its currency. The positions
  are read as `get_last_grouped_by_entity` reads them: each entity's real positions added together, then its virtual
  ones (`position_aggregation`; Python merges products in the hash order of a `set` of product types, which reaches
  no answer, as `jsonify` sorts the keys). Python checks every contribution date against every month boundary; the
  months only advance, so Rust walks each contribution's dates with a cursor and gets the same dates in the same
  order. Date arithmetic beyond the calendar (Python's `ValueError` or `OverflowError`), a decimal signal and stored
  values Rust does not read pass the request on.

No in-memory state of Python depends on these tables: the templates, the MCP configuration and the data of the
forecast are read from the database on every request.

## Whole positions

Slice P8c ports the writes of whole position snapshots: saving the positions the user enters, settling, partly
amortising and unsettling manual investments, settling a pending flow on a manual account, saving the commodities,
the tracked quote and loan updates, deleting a wallet whose positions are saved again, and the computation of the net
worth timeline.

- **The position writer** (`infra-db/src/position_write.rs`, `PositionStore`) inserts a position and every product as
  `PositionSQLRepository.save` does, each value as Python binds it: `str(Dezimal)` (since `Dezimal` keeps Python's
  exponent, the same text), `isoformat()`, `1`/`0` for flags; `Dezimal` has no `__bool__`, so `str(x) if x else None`
  keeps a zero, and `str(None)` of a missing value Python writes as `None` is written so as well. A crowdlending
  summary with a distribution, which Python writes as `json.dumps` of its dict, passes the request on.
- **The snapshot writer** (`core_app::services::position_snapshot`, `ManualPositionSnapshotWriter`) keeps one manual
  snapshot per entity and local day as Python does, gives every entry a new id with the links of cards, portfolios
  and funds moved along (`regenerate_snapshot_ids`), stores the tracking data of the entries (the reference of a
  tracked loan from its outstanding and next installment), and keeps the periodic flows of properties linked to a
  loan in step (`sync_linked_loan_flows`). `services::manual_historic` is `ManualHistoricWriter`: one row of the
  history per running manual investment, keyed by its `manual_key`, with its investment transaction.
- **The manual positions** are read in the order of the request text (`json_order`), each entry in the order Python
  evaluates the arguments of its dataclass, so that the first error is Python's (`400 MISSING_FIELDS`, an enum's
  message, `Unsupported payload shape`); a value pydantic or `Decimal` reads with its own coercions or messages, a
  crypto asset with several external ids (whose first one, in the order of the text, picks the provider), and every
  error Python answers with `500` (which it also reports) pass the request on.
- **Market data.** The fiat rates, metal prices, quotes and crypto asset details come from the same clients and
  caches as the rates refresh (`Market::fiat`, `Market::metals`, the instrument adapter, the crypto client), fetched
  from the blocking thread of the request (`routes::position_writes::BlockingMarket`), as Python awaits them inside its
  use case. A provider that fails passes the request on.
- **Transactions.** Each request is one transaction. The tracked updates record their run (`tracked_updates`) with
  `skip_last_update` in Python; Rust commits without recording a change of the data when only that row changed.
  The computing net worth timeline stores its points the same way.
- **The net worth timeline** (`ComputeNetworthTimeline`) is `_compute_and_persist`: the position snapshots (real ones
  per entity and account, each manual import as one), the SHA-256 signature of what changes every point
  (`networth_timeline::signature`), the historic metal prices where commodities are revalued, and the points carried
  forward day by day, stored from the first day not yet computed (or all of them when the signature changed).

The fixtures (`db_routes/position_writes.py`, slices `position_writes` and `networth_writes`) use a new database,
`positions` (`db_routes/position_snapshots.py`: a manual bank with a tracked loan and ETF, a crowdfunding platform
with running and settled investments of the history, bitcoin outside a wallet, the commodities, pending flows in two
currencies, one manual import the day before TODAY) and `throttled` (runs of the tracked updates two hours earlier);
the clocks are fixed at noon of TODAY and the market data come from the fake upstream, warmed up as at startup.
New transactions get the refs `manual-<hex>` and `manual-settlement-<hex>`, which `harness.changes` records with
`<hex>` for the random part.

## Market data

Slice P8a moves the market data to Rust: the exchange rates with their refresh, the metal and crypto prices, the
Euribor, and the historic metal prices of the gains timeline. Rust fetches them itself, through one shared outbound
HTTP client, and converts with its own rates; the cash flow and the timelines no longer pass requests on for a rate.

```mermaid
flowchart LR
  P[Providers: currency API, gold-api, Royal Mint,<br/>DIA, CoinGecko, ECB, METAL_RATES_URL] -->|infra-http| M[infra-market<br/>clients and caches]
  M --> U[GetExchangeRates<br/>core-app]
  U -->|publish| S[rates in memory<br/>rates.json]
  S --> C[cash flow, timelines]
  U --> R[GET /api/v1/exchange-rates]
  M --> E[GET /api/v1/rates/euribor]
```

- **Outbound HTTP** (`infra-http`). hyper-util's pooled client, HTTP/1.1, with TLS by rustls and the `ring` provider
  (no cmake, a C compiler suffices). The trusted roots are Mozilla's, compiled in by `webpki-roots`: the server image
  needs no CA store, and every installation trusts the same authorities, which a release of the crate updates. Every
  request has one deadline over connecting, the headers and the body (15 seconds unless the client asks for another,
  as Python's `DEFAULT_TIMEOUT`), a bound on the body (16 MiB, larger for the coin lists), and follows at most five
  redirects of a `GET`, never from `https` to `http`. No compression is asked for (no `Accept-Encoding`), so no
  decoder is needed; the providers answer plain JSON of a few KiB to a few MiB. The User-Agent names Ferrofolio and
  its version. No cookies are kept, as Python's `NoCookieTransport` drops them. `backoff::send_with_backoff` is
  `http_get_with_backoff`: retries on failed requests and on `429`/`408` with `factor × base^attempt` plus a random
  share of `factor`, an optional cooldown before every attempt; CoinGecko uses it as in Python (5 retries, base 2.75,
  factor 1.6, one second of cooldown). Tests never reach the network: every client takes its base URL from
  `MarketSources`, which tests point at `infra_http::fake::FakeUpstream`, a local server answering canned responses.
- **The providers** (`infra-market`) follow Python's clients request by request, with Python's in-memory caches
  (`aiocache`): the fiat rates of EUR and USD from the currency API with its fallback mirror (two hours; an empty
  matrix is not cached), the current metal prices from gold-api.com and, where it gets no answer, the Royal Mint
  (20 minutes, a missing price 30 seconds; an error status ends the lookup as in Python), the crypto prices (DIA for a
  single listed coin in US dollars, converted with the fiat rates; CoinGecko by the id of the dataset's dominant coin
  or by symbol, tokens by address through the coin list; the CoinGecko and CoinMarketCap datasets of
  `CRYPTO_DATASET_URL` and the copies in the data directory as fallback; 20 minutes), the Euribor from the ECB (a day,
  an empty answer too), and the historic metal prices of `METAL_RATES_URL` (twelve hours). JSON numbers are read as
  Python's `json` and `Dezimal` read them: an integer exactly, a number with a fraction or an exponent as the float it
  rounds to, written as `repr` (`infra_market::pyjson`).
- **The refresh** (`core_app::use_cases::get_exchange_rates`) is Python's `GetExchangeRatesImpl` statement by
  statement: the matrix `rates[base][quote]` of the supported currencies, the fiat rates merged into what is loaded,
  the inverse prices of the metals and of the crypto assets (the positions' coins and tokens after a login, the base
  coins BTC, ETH, LTC, TRX and BNB before), PUSD at the rate of USDC. A request refreshes when no matrix is loaded or
  the fiat rates are five minutes old; the metals and crypto prices are fetched at once within one deadline of eight
  seconds (`TokioJobScheduler`, Python's `_default_job_scheduler`); `cached` reads the matrix without waiting for a
  refresh. One refresh runs at a time, as under Python's lock. The route reads the crypto assets of the positions
  before it refreshes (`get_last_grouped_by_entity` of crypto and accounts), so that it can pass the request on to
  Python before any state changes where it cannot read them as Python does.
- **Storage.** `rates.json` in the data directory is read once when the server starts; the matrix is saved at most
  once an hour, written to a temporary file and renamed. Python's storage keeps the very dictionary the use case goes on
  changing once it has loaded or saved it, so the other use cases convert with the current matrix; Rust publishes each
  change of the matrix to its storage in the same cases (`ExchangeRateStorage::publish`). The cash flow and the
  timelines read the storage.
- **Startup.** `server.py` refreshes the rates before it serves (`execute(initial_load=not auto_log)`); Rust starts the
  same refresh as a task of the server once Python is ready, with the stored rates of the data directory: only the fiat
  rates where the stored ones are older than five minutes, everything where none are stored, with the positions' crypto
  assets after the automatic login (`USERNAME`, `PASSWORD`).
- **Python's state.** The routes that stay in Python and need rates (saving commodities, settling a pending flow, the
  tracked quotes, the computing net worth timeline, the MCP server) keep Python's own providers and storage. Python's
  storage now reads `rates.json` again whenever the file changed since it read or wrote it (modification time and size),
  and writes it to a temporary file and renames it, so that it converts with what either process saved last.

Both Python and Rust refresh on their own from the same sources and the same files; their matrices can differ for as
long as their refreshes happen at different times (see [Known deviations](#known-deviations)). The parity fixtures of
the market data (`tests/parity/db_routes/market.py`, `upstream.py`) point every Python client at a fake upstream that
serves recorded answers, with a failing source, a fallback, a connection closed without an answer and malformed values
among them; the slice's context records the answers, from which the Rust test serves the same bytes
(`tests/common/market.rs`). The cash flow and the timelines are recorded with the rates of Python's refresh at startup
against the same fake upstream, and the Rust test refreshes against it before it replays them, so that both convert
with identical rates; a second slice of the gains timeline sets a source of historic metal prices on it.

### Instruments and crypto assets

Slice P8b ports the instrument providers of `client/instrument` and the search half of the crypto asset client, and
gives the gains timeline the instrument prices and splits (see [The timelines](#the-timelines)).

- **The adapter** (`infra_market::instrument`, `instrument_provider_adapter.py`) asks the providers in Python's order and
  falls back where one fails or has nothing: stocks from TradingView, then Yahoo; funds and ETFs from Finect,
  extraETF (ETFs), Yahoo and the local ETF list (ETFs) (the Financial Times' search, which refused every request
  with `403`, was removed in slice P8c, in Python too); the details of stocks from Yahoo, of funds and ETFs from
  Finect, Yahoo, justETF and extraETF; the daily prices of stocks from Yahoo, of ETFs from Finect, justETF and Yahoo,
  of funds from Finect and Yahoo, the source that answered last first; the splits from Yahoo. At most 15 search
  results; prices in pence (`GBp`, `GBX`) become pounds. Each client keeps Python's in-memory caches (`aiocache`, the
  same keys and times to live, failures cached where Python caches them).
- **Yahoo** is reached directly, as yfinance 1.8 reaches it for the calls Python makes (`instrument/yahoo.rs`): Yahoo's
  cookie and crumb, `/v1/finance/lookup` (read as the pandas frame reads the documents), the exchange's time zone and
  the daily chart between the midnights of two days in it, cleaned as yfinance cleans daily rows (a row past the end
  dropped, a bar just before midnight moved to the next day, splits merged into the row of their day or added as rows
  of their own, the last of two rows of a day kept, rows without any value dropped), the currency of the five days'
  chart, and `quoteSummary` with `/v7/finance/quote` for the details. `FastInfo.get("last_price")`, which Python asks
  for, is always `None` in yfinance (it knows only camel-case keys), so the details' price is `info`'s in both. No
  pandas, no yfinance: the chart rows are read as floats (Python's numpy floats), split ratios divided through exact
  decimals.
- **justETF**'s details read the profile page (the title and the fund currency of its second table, `instrument/html.rs`
  reads just that much HTML) and the first live quote over a WebSocket within two seconds (`infra_http::websocket`:
  the handshake over the shared client's connection with the accept key checked, frames read until a text message).
- **The local ETF list** was a Python pickle; `scripts/convert_local_etfs.py` turned it into
  `crates/infra-market/data/etfs.json` (ISIN, ticker, name and currency, the only fields the client reads), which the
  binary embeds and Python's `LocalEtfClient` reads too (the image copies it next to the package).
- **Crypto assets**: the search filters CoinGecko's coin list by the prefix of the symbol or name and names the
  platforms from CoinGecko's platform list (each cached for five days, the coin datasets first where they are
  configured), the CoinMarketCap dataset where CoinGecko has nothing; the details are CoinGecko's coin (an hour), the
  CoinGecko dataset where CoinGecko fails. JSON objects whose order reaches an answer (the platforms of a coin, the
  returns of extraETF) are read in the order of the text (`infra_market::pyjson::PyJson`), as Python's dicts keep it.

The parity fixtures (`tests/parity/db_routes/assets.py`, `instrument_upstream.py`) point every Python client at the fake
upstream, yfinance through its URL constants with the crumb the fake serves; its time zone cache lives in a temporary
directory and its request for the trailing PEG ratio, which nothing reads, is left out. The fake upstream also answers
HTML pages and a WebSocket handshake with one message. The gains timeline's providers answer from
`db_routes/instrument_history.py`, which writes the answer of each request as it arrives and keeps it in the slice's
context, from which the Rust test serves it.

## Dependencies

Slice P8c adds no crate. jiff's feature `tzdb-bundle-always` compiles the IANA time zone database into the binary
(`jiff-tzdb`, already in `Cargo.lock` for Windows): Yahoo's prices are cut at the midnights of each exchange's zone,
and an image without `/usr/share/zoneinfo` would otherwise have no zones and no Yahoo history. A system copy is still
read first. `core-domain` now uses `sha2` (already in the workspace) for the signature of the net worth timeline.

Every crate outside the workspace needs a reason, its latest stable version and a pass of `cargo deny check`.
Slice P8a adds the outbound HTTP client; before it the workspace had 140 packages in `Cargo.lock` (`cargo tree -e
normal` 243 lines), after it 162 (290 lines). Of the 22 new packages, two are the workspace crates `infra-http` and
`infra-market`, and ten are `windows-*` target crates that `ring` names and Linux never builds; ten are compiled:

| Crate | Why |
|---|---|
| `rustls` 0.23 (features `ring`, `std`, `tls12`) | TLS in Rust; no OpenSSL in the outbound path. Without its default `aws-lc-rs` provider, which needs cmake and a large C build |
| `ring` 0.17 (through rustls) | The cryptography of rustls; builds with a C compiler only. Pulls `untrusted`, and a second `getrandom` (0.2) beside the workspace's 0.4 |
| `rustls-webpki`, `rustls-pki-types`, `subtle`, `zeroize`, `untrusted` (through rustls) | Certificate verification and the types and constant-time helpers rustls needs |
| `tokio-rustls` 0.26 (features `ring`, `tls12`) | TLS over tokio's TCP streams for the connector of hyper-util; the alternative, `hyper-rustls`, would add itself and optional crates for a connector of a hundred lines (`infra-http/src/connector.rs`) |
| `webpki-roots` 1.0 | Mozilla's root certificates compiled in: the server image needs no CA store and trusts the same roots everywhere. Its data is under the CDLA-Permissive-2.0, which `deny.toml` allows for this crate only |

`infra-http` otherwise uses what the workspace had: `hyper`, `hyper-util` (client-legacy, http1, tokio),
`http-body-util`, `http`, `bytes`, `tower-service`, `tokio`, `serde`, `serde_json`, `thiserror`, `tracing` and
`getrandom` (the jitter of the backoff); `hyper`'s `server` feature, which axum enables anyway, only for the fake
upstream of tests. No crate for compression, cookies, URLs or a full HTTP client such as `reqwest` was added.

Slice P8b adds no crate: Yahoo is reached without yfinance or pandas, justETF's page is read without an HTML parser
(the title and one table), its live quote without a WebSocket crate (the handshake through hyper's upgrade, SHA-1 and
Base64 of the accept key and the frames in `infra_http::websocket`, about 250 lines), and the local ETF list is JSON
read with serde_json. `infra-market` now names `serde` and `http`, and `infra-http` tokio's `io-util` feature, all
already in the workspace: `Cargo.lock` keeps its 162 packages, and `cargo tree -e normal` grows from 290 to 292 lines
for the two new edges.

## Sessions

Rust holds the API sessions (phase 4, slice 1). It issues and checks the tokens clients use, as Python's
`InMemoryApiSessionStore` did: 32 random bytes in URL-safe Base64, kept only as their SHA-256 digest, valid until the
next logout, or for a remembered session until `FERROFOLIO_API_SESSION_REMEMBER_DAYS` days have passed.
`FERROFOLIO_API_SESSION` and `FERROFOLIO_API_SESSION_REMEMBER_DAYS` are read by both processes from the same environment,
with the rules of `ferrofolio/args.py`; with sessions off, Rust keeps none and passes login, signup and logout on
unchanged. Python keeps its session guard, its login and its logout, and stays the second line of defence:

```mermaid
sequenceDiagram
  participant C as Client
  participant R as Rust
  participant P as Python
  C->>R: POST /api/v1/login with username, password, remember
  R->>P: the same body, with remember false appended
  P-->>R: 200 with the backend token
  R-->>C: 200 with a new client token, not to be cached
  C->>R: GET /api/v1/positions with the client token
  R->>P: GET /api/v1/positions with the backend token
```

- **Login and signup.** When Python answers `200` with its token, Rust keeps that token as the backend token, starts
  a session and answers with a token of its own; Python's token never reaches a client. A `200` without a token is
  answered with `502` rather than passed on. Every other answer, such as `204` for a guest's signup or an error, passes
  through and starts no session. Rust reads the body to do this, with the limits and the body budget of the ported
  routes. A logout that ends the sessions while a login is with Python may have ended the backend token as well, so
  that login starts no session and is answered with `500 UNEXPECTED_ERROR`; the client logs in again.
- **The backend token lasts until the logout.** Rust appends `"remember": false` to the JSON object of a login, and
  Python's `json` module keeps the last of repeated keys; the rest of the body reaches Python unchanged. Rust applies
  the client's `remember` to its own session, so the backend token outlives the session. Each session keeps the backend
  token of its own login and never uses a later one, so a session that Python has ended stays ended there, whatever
  logins follow. A body Rust cannot read as a JSON object goes on unchanged, so that Python answers it as
  before; should Python accept it, Rust starts no session and answers `400 INVALID_REQUEST`.
- **Requests.** A request with the token of a valid session reaches Python with `Authorization: Bearer` and the
  backend token instead. Every other request reaches Python as the client sent it, so Python's session guard and its
  status route decide about it as before: with a token Python does not know, the data counts as locked for the
  status, and a guarded route answers `401 NOT_LOGGED` while the data is unlocked. The token of the MCP endpoint,
  which Python checks itself, passes through untouched.
- **Logout.** Rust passes it on, with the backend token for a valid session. Python's logout handler ends its sessions
  before anything else, so they may be gone whenever the request reached it, and a session Rust kept would come back
  with the backend token of the next login. A logout with a valid session carries the backend token, which Python's
  guard accepts, so Rust ends every session and forgets the backend token before it passes the logout on; a login
  still with Python then starts no session either. Any other logout ends them once Python has answered, unless it
  refused with a `3xx` or `4xx`, such as the `401` of its guard while the data is unlocked: on success, on a server
  error and when the connection fails. Such a logout runs to its end even when the client goes away. Python only lets
  it through while the data is locked; until it answers, Rust's sessions still pass the ported routes, while their
  backend tokens, which Python has ended, are refused on every forwarded route.
- **Unlocking.** Once Python has accepted a login or signup, with or without a token, and unless it is a guest's
  signup, Rust opens the user's database itself, with the password from the request (writes only through
  `Database::write`, see [Routes that write the database](#routes-that-write-the-database)): it finds the user's
  id in `profiles.json` in the data directory, as Python's `get_user` does, and opens `profiles/<id>/data.db` with
  `infra-db` (see [Database](#database)). Python has migrated the database before it answered. Rust also opens it
  with the credentials of Python's automatic login at startup (`USERNAME` and `PASSWORD`), and, without API sessions,
  at a login Python refuses with `409` because the data is already unlocked, when the password opens the database.
  Python checks that a login names the unlocked user only when it answers with a token: it refuses every login with
  `409` while unlocked, and answers `204` to a login that a concurrent one overtook (`AlreadyUnlockedError`), whichever
  user they name. With API sessions Rust therefore ignores a `204`, after which the overtaking login's `200` unlocks
  the database; without them, after a `204` or `409`, it opens the database only if `GET /api/v1/status` names the
  login's user as the one Python unlocked, so that it never holds another user's database than the one Python serves.
  A further login of the user whose database Rust holds, from another client for example, keeps the open connection
  instead of deriving the key again. The logout that ends the sessions closes it, and a login that a logout overtakes
  keeps it closed. If Rust cannot open it, for example because the profile is missing, the login still succeeds. Rust keeps the credentials while the
  database is open, as Python's `DBManager` keeps the password, so that it can open it again: a change of the
  password (`POST /api/v1/change-password`) rewrites it with a new key. SQLite names the WAL and shared-memory files after the
  path, so a connection Rust kept open meanwhile would leave the old ones for Python's new connection, which can
  corrupt the new database. Rust therefore opens, installs and reads its connection only under a readers-writer lock
  (`Sessions::open_and_unlock`, `Sessions::with_database`). It reads the body of such a request first, so that a
  client that stalls while sending it holds no lock, then takes the lock for writing, which waits for readers and for
  logins that are opening the database, closes the connection, and holds the lock until Python has answered, also
  when the client goes away. Meanwhile a reader fails at once as for locked data, and a login waits before it opens
  the database. Afterwards a reader opens the database again (`UserDatabase::current`), as it does when the file has
  been replaced in any other way. After a successful change of the password, when the connection to Python fails, and
  when Python refuses or fails such a request, Rust drops the connection together with the credentials: a change of
  the password rekeys the file and locks it, and a failed one may still be writing it or may have rekeyed the file
  and locked the data before it failed. Nothing opens it until the next login, and a
  login that reached Rust before, and waited for the lock, keeps it closed as well. Only a request without a valid
  session, which Python's session guard refuses while the data is unlocked, leaves the connection alone, so that a
  client without a session cannot close it. Ported routes read the database only through `Sessions::with_database`, on the blocking pool.
  The `guest` flag of a signup is read with pydantic's rules for a `bool`, as Python's `LoginRequest` does.
- **Ported routes** need the data unlocked. With API sessions they check the session in Rust, which exists only
  between a login and the logout. Without them they still ask Python, which also unlocks and locks the data without a
  login Rust sees (the automatic login, a failed change of the password): they send `GET /api/v1/status` and
  proceed only on `UNLOCKED`, answer `502` when Python cannot be reached or its answer is not a readable status, and
  `504` when it does not answer within 30 seconds. Routes that read the database ask Python with API sessions too
  (see [Routes that read the database](#routes-that-read-the-database)).

Rust learns of an unlock and a lock only through the login, signup and logout it passes on, and the automatic login.
Python can also lock the data on its own, when a change of the password fails after it has closed the database. The
sessions then stay valid in both processes, as they did in Python, and ported routes keep accepting them until a login
of another user opens that user's database, which ends them in Rust, so that no session reads the data of a user it
does not belong to.
Without API sessions such a login is refused with `409`, and Rust opens the database with its password if Python's
status names its user. A route that reads the database answers from Rust's database only while Python reports the
data unlocked for the request, and passes it on to Python otherwise, so it neither reads a database Python has closed
nor answers as locked while Rust has none open.

Each session also remembers the user its login named, and reads Rust's database only while that user's is the one
Rust holds. A login Python accepts but whose database Rust cannot open, or a session that starts only after another
user's login has opened that user's database, therefore never reads another user's data; its requests go to Python.
A request Rust cannot read for in this way goes to Python before it waits for a permit for blocking work, so it is
never refused as busy where Python would answer.

## Parity tests

A route moves to Rust together with fixtures recorded from the Python route.
`tests/parity/generate_calculation_fixtures.py` sends hand-written and seeded random requests through the real Quart
routes and the production session guard, with a fixed date, and writes the responses to
`crates/server/tests/fixtures/calculations_parity.json`.
`crates/server/tests/parity_calculations.rs` replays every case against the Rust router. CI runs every generator
with `--check` in the `Parity` job, so the fixtures cannot drift from the Python code; the Rust tests that replay
them run in the `Rust` job.

Every generator under `tests/parity` runs only on the CPython version CI uses, which it reads from
`.github/workflows/ci.yml`, and stops with a message on any other: error messages and the Unicode database differ
between versions, and a fixture recorded with another one would not match what CI records.

`tests/parity/generate_timeline_fixtures.py` records the gains timeline's calculation itself: it runs Python's unit
tests of the use case (`tests/unit/application/use_cases/test_get_gains_timeline.py`,
`test_gains_timeline_market_flows.py`, `test_gains_timeline_split_checks.py`) with pytest, the clock fixed, the hash
seed at 0 and counted ids, and writes every timeline they compute, with what the use case's ports and market data
gave it, to `crates/server/tests/fixtures/gains_timeline_functions.json`; since slice P8b also every call to the
instrument history provider and the price cache with its arguments and the answer the use case read, which the Rust
test serves in order and requires Rust to make identically. `crates/server/tests/parity_gains_functions.rs`
feeds the same inputs, rates and prices included, to the Rust calculation and requires the same timeline, figure by
figure. Consecutive days with the same figures are stored as one run to keep the file small.

Regenerate the fixtures after changing a Python calculator:

```sh
python tests/parity/generate_calculation_fixtures.py --output crates/server/tests/fixtures/calculations_parity.json
```

Each case states what it compares:

| Mode | Rust must return |
|---|---|
| `full` | The status and the body of Python's response; numbers compare by value |
| `status_code` | The status and the `code` field; used where Python's message comes from pydantic |
| `status` | The status only; available for answers that are not JSON, no case uses it at present |
| `deviation` | The status and code recorded with the reason for the deviation, or, for a case with an `equivalent_request`, Python's status and body for that request as Rust reads it (stored in `deviation.body`); the fixture keeps a digest of Python's body so that `--check` notices when Python's answer changes |
| `forwarded` | That Rust passes the request on to Python, which then gives the recorded answer; used by routes that read the database (see below) |

### Routes that read the database

`tests/parity/generate_db_route_fixtures.py` records the routes that read the user's database. A slice of the port
(`tests/parity/db_routes/<slice>.py`) defines scenarios: databases the Python backend creates with `DBManager` and
every migration and fills with fixed data through its repositories or their queries. Each is committed as
`crates/server/tests/fixtures/db_routes/<scenario>.db`, with the user and the password in the generator; the
scenario `empty`, which holds nothing beyond what the migrations seed, is shared by every slice. A database file takes
about 800 KB and is rewritten with every migration, so slices share scenarios where they can. `databases.json`
records the migrations of each database and its contents: the tables its scenario writes row by row, and every other
table by its number of rows, because the migrations seed rows with random ids and the current time.

Each case of a slice sends a request through the real Quart route and the production session guard against the
committed database of its scenario, with the data unlocked or locked and with a valid session, an unknown token or
none, in the time zone `CET-1CEST,M3.5.0,M10.5.0/3`, which Rust reads without a time zone database and which has
daylight saving time; the answers go to `<slice>.json`. Functions behind a route that one database row per case
cannot cover, such as parsers, are recorded there too. SQLCipher salts every database, so `--check`, which CI runs,
creates every scenario anew and requires the same contents as from the committed file, requires the migrations of
the current version, and records every case again against the committed files.

`crates/server/tests/common/database.rs` copies a fixture database into a data directory laid out as the backend lays
it out and starts the router with a stand-in for Python that accepts the login, reports the lock state on
`GET /api/v1/status` and answers every other request with a mark of the request as it arrived: its method, its URI
and its `Authorization` header. Tests log in through the router, so Rust opens the database as at a real login;
`database_harness.rs` checks that this opens every fixture database, with and without API sessions. A case that Rust
must pass on to Python compares `forwarded`: the stand-in received the same method and URI, and the backend token in
place of the client's session token, and Python then gives the recorded answer. The mark does not cover the body or
other headers; that the gateway passes those on unchanged is tested in `gateway.rs`.

Regenerate the fixtures after adding a migration or changing a slice:

```sh
python tests/parity/generate_db_route_fixtures.py --output crates/server/tests/fixtures/db_routes
```

SQLCipher salts every file, so `--output` keeps a committed database that still holds what its scenario defines and
writes only new or changed ones, and those whose schema lacks a table the scenario fills; the binary files change only
when their data does. A scenario's `normalize` replaces values the migrations generate anew in every database, such as
the ids of the seeded labels, with fixed ones, so that the comparison still sees every change to the scenario's own
rows. A slice's parity test replays its
cases with `common::database::replay`, which logs in once per database and lock state, and checks the functions it
records under `functions` against the Rust functions they describe (the labels record `uuid.UUID()` and the label
enums for inputs no database row could show; the labeling rules record how Python reads stored conditions, and the
periodic flows how Python maps stored rows, in the forms its writer produces, which Rust must read identically, and in
many it does not, where Rust may only pass the request on; the periodic flows also record the next date for every
frequency over starts and days around month ends, leap days and the end of the range; the pending flows record how
`args.get(name, type=int)` reads `page` and `limit`; the positions record the next payment date of loans over
creations and maturities around month ends, leap days and the end of the range). The integrations are recorded twice,
outside a container and inside one (`integrations.json`, `integrations_container.json`), as their `context` names it. The transactions record
how pydantic reads the dates of the query and the GLOB and LIKE patterns of searches; Rust must read each date it
reads to the same text and may pass the others on. The money events are recorded on three days, today, the day a
factoring investment matures and the day a real estate extension ends, each a slice with its own `context`. Their
data lives in the ledger of the portfolio databases (`db_routes/ledger.py`), which the portfolio scenario writes after
its positions. The cash flow, recurring movements, real estate, templates, MCP configuration and AI providers
share the household databases (`db_routes/household.py`): two years of movements, flows, contributions, ignored
movements, properties with linked loans, templates and configuration, and one invalid value per table. The cash flow
records `counterparty_key` and the iteration order of label sets under `functions`; the timelines
(`db_routes/timelines.py`) have a database of their own, holding most of a year of snapshots, transactions, a
settlement, manual imports, stored net worth points and a mortgaged property, and also read the household and
portfolio databases. The net worth cases that compute and store points come last, since Python writes to the copy of
the database it records against; the telemetry consent writes the
version of `telemetry.json` each case names in its query before the request, which the Rust test does as well
(`common::database::replay_with`). A slice whose route reads the
date records with a fixed day, which it names in its `context` and the Rust test sets as the server's clock. A case with a valid session on unlocked data that Rust passes on because of the data it finds is marked
`passed_on` and compares as `forwarded`, with the backend token of the session. A body Python writes with `NaN` or `Infinity` is
recorded as no body, since it is not JSON.

The ids of rows are read with `core_domain::pyuuid::parse`, which follows `uuid.UUID(text)` exactly: it removes every
`urn:` and `uuid:`, strips braces from both ends, removes every hyphen, and reads the 32 remaining characters with `int(text, 16)`, which accepts
surrounding whitespace, a `+`, a `0x` prefix, single underscores and decimal digits of any script, and answers with
Python's messages otherwise. A route that maps an id Python cannot read answers `500 UNEXPECTED_ERROR` with the same
message as Python.

### Known deviations

| Input | Python | Rust |
|---|---|---|
| A period rate of exactly −100 % | Computes with `Decimal` infinities, `0 ** -n` is `Infinity` | `500 UNEXPECTED_ERROR`, division by zero |
| `NaN` or `Infinity` as an amount | Accepted by `Decimal`; the loan calculator rejects it with `400 INVALID_REQUEST` (L12), the savings calculator fails later | `400 INVALID_REQUEST` when the request is read |
| An amount with more than 38 significant digits, in any form | Kept exactly as a string or integer, rounded to a float as a number with a fraction or an exponent | `400 INVALID_REQUEST` |
| A JSON number with a fraction or an exponent whose value a float cannot hold exactly, up to 38 significant digits | Rounded to a float first | Kept exactly |
| A request body above 1 MiB | Accepted up to 50 MB | `413 PAYLOAD_TOO_LARGE`; a decoded JSON value takes many times the memory of its text |
| An object whose first key is `$serde_json::private::Number`, serde_json's private token for exact numbers | An unknown field, ignored | `400 INVALID_REQUEST` |
| A request body that is JSON but neither an object nor empty (for example `[1]`), or a `retirement` that is neither an object nor `null` | `500` | `400 INVALID_REQUEST` |
| Malformed JSON | `400` with an HTML page | `400 INVALID_REQUEST` as JSON |
| The literals `NaN`, `Infinity` and `-Infinity`, which are not JSON | Accepted by the `json` module; the loan calculator rejects them with `400`, as not finite | `400 INVALID_REQUEST`, the body is not JSON |
| An integer field beyond the float range, such as `"years": 1e400` | Read as infinity, fails with `500` | `400 INVALID_REQUEST` with Python's message |
| `fixed_years` beyond 64 bits | Accepted; the fixed period never ends | `400 INVALID_REQUEST` |
| `withdrawal_years` beyond 64 bits | Computed; without a `withdrawal_amount` the withdrawal loop runs for that many periods and does not finish in practice | `400 INVALID_REQUEST` |
| An amount whose exponent is beyond 32 bits, such as `"1e-2147483649"` or `"0e999999999999999999"` | Accepted by `Decimal` up to its own limits (it rejects `"0e1000000000000000000"`) | `400 INVALID_REQUEST`; a stored labeling rule condition with such an amount is passed on to Python |
| A number in the response beyond the float range, such as a rate of `1e400` echoed back when no amount has to be rounded | `200` with `Infinity`, which is not JSON | `500 UNEXPECTED_ERROR` |
| Messages of pydantic validation errors | Full pydantic text | The first lines of it |
| More than 200 years of accumulation or retirement, or more than 50 scenarios (savings) | Computed, however long it takes and however much memory it needs | `400 INVALID_REQUEST` |
| A calculation that finds every core busy for 30 seconds (no fixture case, which would need concurrent requests; `tests/gateway.rs` covers it) | Waits; a calculation blocks Python's event loop and every other request with it | `503 SERVER_BUSY` with `Retry-After: 5` |
| A request body nested deeper than 128 levels, also in a field the route ignores | Accepted | `400 INVALID_REQUEST`; serde_json's recursion limit keeps a crafted body from exhausting the stack |
| A calculator route while the database is locked, with or without a session | Allowed: the session guard lets everything through while locked | `401 NOT_LOGGED` (fixture cases "no session while the data is locked" and "session while the data is locked"; Rust holds no session while the data is locked, so the second case sends the token of a session a logout has ended) |
| A login or signup body above 1 MiB | Accepted up to 50 MB | `413 PAYLOAD_TOO_LARGE`; Rust reads the body to ask for a lasting backend token |
| A change-password body above 1 MiB | Accepted up to 50 MB | `413 PAYLOAD_TOO_LARGE`; Rust reads the body before it closes its connection for the replacement |
| More than four changes of the password at once, running or waiting | Run one after another | `503 SERVER_BUSY` with `Retry-After: 5` for the fifth and later, before their body is read; waiting ones would otherwise hold the body budget that logins and calculations need |
| The end of a remembered session | The remember period is added to the local wall-clock time, so a change to or from daylight saving time in between moves the end by the size of the change | Exactly that many days of 24 hours after the login |
| A login body Python reads but serde_json does not, such as one with `NaN`, a lone surrogate escape or in UTF-16 | Logged in | `400 INVALID_REQUEST` and no session, as Rust cannot ask for a lasting backend token; Python has unlocked the data |
| A `remember` that is an object whose first key is serde_json's private number token | True, a non-empty dict | Read as the number, so `{"$serde_json::private::Number": "0"}` is false and the session lasts until the logout, as with `false` |
| A logout whose answer does not arrive, for example because the connection to Python broke | Its sessions end if the handler ran | A logout with a valid session has ended Rust's sessions before it was passed on; any other ends them when the connection fails, or when a late answer arrives that is not a `3xx` or `4xx` refusal. If the request never reached the handler, Python's data stays unlocked until the next logout |
| A logout without a session that Python, having locked the data on its own, lets through and answers late | Its sessions have ended | Until the answer, Rust's sessions still pass the calculators, which read no data; routes that read the database ask Python, which has locked the data, and pass the request on; forwarded requests carry their own, ended backend tokens and are refused by Python |
| A login that Python answers with `200` but without a token | Passed on | `502 BACKEND_UNAVAILABLE`; the answer is not passed on |
| A login that is still with Python when a logout ends the sessions | Whichever Python handles last decides | `500 UNEXPECTED_ERROR`, no session |
| `lastUpdate` of the settings when no section asked for has a stored time | The time Python started | The time the Rust server started, after Python is ready, so a few seconds later |
| A stored settings section that Python's `json` module reads but serde_json does not: `NaN`, `Infinity`, a lone surrogate escape, nesting deeper than 128 levels, bytes in UTF-16 or UTF-32 (fixture deviation cases) | Read; a value its validation rejects leaves the section's defaults as in Rust, but one in a field it ignores does not | The section's defaults |
| An integer in a settings section beyond 64 bits (fixture deviation case) | Kept | The section's defaults |
| A session of one user after Python locked the data on its own and another user logged in | Valid, and reads the other user's data | Ended when the other user's login opens that user's database; a read already admitted with it is refused and passed on to Python |
| The real estate equity of `GET /api/v1/networth-timeline?no_calculation=true` within an hour of a fetch that changed a linked loan | The series cached before the fetch, with the previous outstanding | Computed from the loan positions of the request |
| `GET /api/v1/gains-timeline` within an hour of a change that leaves the data version (`sys_config.last_update`) as it was | The timeline cached for the same query | Computed from the data of the request |
| The exchange rates of the two processes (no fixture case; refresh timing) | Python refreshes when its own routes ask (the MCP server, its startup) and converts with its matrix, or with `rates.json` once the other process rewrote it | Rust refreshes on its routes and at its startup; both fetch from the same sources and save to the same file at most once an hour, so for up to an hour after a refresh one may convert with older rates than the other |
| The refresh when the server starts | Runs before Python serves; with stored rates older than five minutes that cannot be refreshed, Python fails to start | Runs as a task once Python is ready, while Rust already serves (a request meanwhile waits for it, `cached` answers the matrix so far); a failure is logged and the stored rates stay |
| A redirect from a provider | httpx follows none and fails on the `3xx` | Followed up to five times, never from `https` to `http` |
| The timeout of a provider request | Per phase (connecting, reading, writing), none where a client passes `None` | One deadline over the whole request, 15 seconds where Python has none |
| A provider value Python's `Decimal` reads but `Dezimal` does not (`NaN`, `Infinity`, more than 38 significant digits) | Read; `NaN` in the fiat rates fails the refresh, the others are dropped later as invalid rates | Dropped when read |
| A malformed observation of the ECB other than a list (for example a string, whose first character Python reads as the rate) | Python's reading of it | `500 UNEXPECTED_ERROR` |
| The message of a failing provider (fixture cases `euribor_failing`, compared by status and code) | httpx's text with the URL | Rust's text with the URL without its query |
| The text of a cached split ratio (`instrument_split_cache.ratio`; prices keep Python's text since slice P8c) | `str(Dezimal(str(float)))`, which keeps `2.0` | The exact quotient, `2`; both read the same value back |
| Yahoo's session | yfinance's curl_cffi session impersonating Chrome, a consent page accepted, the cookie cached on disk, a second "csrf" strategy after an error | Chrome's User-Agent over rustls, the cookie and crumb in memory, one retry with a new crumb |
| A Yahoo lookup whose documents differ in their keys so that pandas fills a NaN into a field Python reads | pydantic rejects the NaN, the lookup fails and the adapter falls back; a NaN price is rounded and written as `NaN` | The same failure for names, symbols and markets; a NaN price fails the lookup too |
| Two tracked updates or commodity saves at once (no fixture case) | Python's in-process lock answers the second with `409 ALREADY_EXECUTING` | Rust's own lock does the same for its requests; the two processes do not share their locks, the database serialises their writes |
| The quotes of the tracked update (no fixture case) | Fetched before each position's own transaction | Fetched within the request's one transaction, so Python's writes wait for it (up to its five seconds) |
| justETF's live quote | The `websockets` client, which offers compression | No extension offered, so the quote arrives uncompressed |

### Weaknesses of the Python reference

Reviews of the port found weaknesses in the Python calculators. They are fixed in Python and Rust together, with
regenerated fixtures, and each pull request points the change out to a maintainer, because a change to money
arithmetic needs a maintainer's decision. A weakness found later is reproduced in Rust until it is fixed, marked with a comment at the
place and listed here, because a ported route keeps its behaviour.

The loan schedule in one sentence: the loan is disbursed on `start`, installment `i` is due `i` periods later (counted
from `start` each time), the last one on or before `end`, and only a loan that ends before its first period is over
has its single installment on `end`; the installments due before today are paid, and the one due
today or next is the current installment. After the last due date that last installment stays the current one, as
before, and a loan whose outstanding is computed from its amount or a tracking reference is repaid: outstanding,
payment and interests are zero, whenever the reference was taken. An outstanding given in the request is still owed
then and due in full, with the last period's interest, also when the loan amount is given too.

| | Where | Fix |
|---|---|---|
| L1 | Loan, outstanding simulated from the start | The simulation applied one installment more than were due, from a schedule that stepped from date to date, so variable and mixed loans reported a lower outstanding than a fixed loan at the same rate. It now applies exactly the installments due before today, each over the installments left, the last one included |
| L2 | Loan, monthly to yearly schedules | Periods were counted in calendar months while the schedule stepped from date to date, so a start on the 31st drifted to the 28th and could count one installment less. Every due date is now counted from the start (31 January, 28 February, 31 March) |
| L3 | Loan, fixed rate with a known amount | Which installments counted as paid depended on how the next installment date had been reached. The installments due before today are paid; the one due today is the current one |
| L4 | Loan, remaining balance | With inconsistent counts the balance could become zero while installments were still unpaid. All paths now count the same installments, so inconsistent counts no longer mark a balance repaid early; rounding small installments to cents can still bring it to zero before the last one |
| L12 | Loan, amounts and rates that are not finite | `NaN` or `Infinity` as an amount or a rate failed later with `500`, or, for a loan past its last installment, answered `200` with zeros. Python now rejects them with `400 INVALID_REQUEST`; Rust never reads them as numbers |
| L5 | Loan, schedule | The loan had an installment on `start` in one place and none in another, with the annuity spread over one installment fewer than the schedule had. The loan is disbursed on `start`; installment `i` is due `i` periods later, the last one on or before `end` |
| L6 | Loan, dates | An `end` before `start` was accepted and gave an installment after the end of the loan; it is now rejected with `400 INVALID_REQUEST`, and so is a negative `fixed_years`, whose fixed period would end before the calendar begins |
| L7 | Loan, end of the calendar | Counting and stepping the schedule went one period past `end`, so a schedule ending at the end of the calendar, or a fixed period of a mixed loan that ends beyond it, failed with `500`; the schedule now takes no step beyond 31 December 9999, and such a fixed period never ends |
| L8 | Loan, request dates | A date that was neither a string nor `null` failed with `500`; it is now rejected with `400 INVALID_REQUEST`, as by the Rust route |
| L9 | Loan, mixed rate | The current installment took the rate in force today, the simulation of the paid installments the rate in force when each period began, so the installment due on the day the fixed period ended paid a different rate than the one applied to it the day after. Every installment now pays the rate in force when its period began |
| L10 | Loan, after the last installment | The last installment never counted as paid, so a loan that had ended still reported the principal of its last installment as outstanding. Once every installment is past, a loan computed from its amount or a tracking reference reports zero outstanding, payment and interests, and an outstanding given in the request is due in full on every path. The tracked-loan refresh, which skipped matured loans, now records that a fixed loan tracked from a reference is repaid |
| L11 | Loan, mixed rate at the end of the calendar | A fixed period ending beyond the calendar was treated as ending on 31 December 9999, so a period beginning on that day paid the floating rate. Such a fixed period never ends |
| S1 | Savings, contribution solved for a retirement | The search counted a withdrawal the balance could not cover as paid. It now counts every withdrawal that is not funded in full, widens its upper bound until that bound funds all of them, stops at once when the base alone does, and returns the smallest contribution in cents with which the projection funds every withdrawal |
| S2 | Savings, contribution solved for a target | The solved contribution used the factor of an ordinary annuity, while the projection lets each contribution earn its period's return, so the projection missed the target by about one period's return. It now uses the factor of an annuity due and, searching from that estimate in both directions, returns the smallest contribution in cents with which the projection reaches the target, also when the base alone would reach it without rounding its returns |
| S3 | Savings, horizon solved for a target | The search applied unrounded returns while the projection rounds them to cents, so the projection could fall short of the target. The search now rounds the same way; a target the rounded returns never reach has no horizon |
| S4 | Savings, retirement | A negative `withdrawal_amount` added to the balance; it is now rejected with `400 INVALID_REQUEST` |
| T1 | Templates, the default of a field several products define (slice P7) | Python took it from a `set` in the hash order of its process, so the same template could show another default after a restart. The first product in the order of the field table decides; Rust answers such templates now instead of passing them on |
| C1 | Manual contributions without a target name (slice P7) | `PeriodicContribution.target_name` was a required `str`, so saving a contribution without one failed with `500`. It is optional; the money events and the MCP tools fall back to the target |
| I1 | Instrument search, extraETF (slice P8b) | The search URL was joined with a double slash (`//api-v3/...`), which extraETF answers with `404`, so the ETF search never reached extraETF. Both ask for `api-v3/search/full/` now |
| I2 | Instrument prices in pounds (slice P8b) | `_is_gbp_pence_currency` took `GBP` (last letter `P`) for pence, so prices quoted in pounds were divided by 100. Only `GBp` and `GBX` are pence now, in Python and Rust |
| S5 | Savings, contributions solved for a target or a retirement | A rate too small to change `1 + rate` made an annuity factor zero and the request fail with `500`; such a rate now counts as zero |
| N1 | Net-worth timeline, memoized points | The signature ignores the holdings of the snapshots, so correcting an amount of a past snapshot keeps every point already memoized. Including them would rebuild the cache, which changes stored money values; Python and Rust reproduce it until a maintainer decides |

## Database

The Python backend keeps each user's data in one SQLCipher database (`data.db` in the user's directory), encrypted
with the user's password, and owns its schema and migrations until the cutover. The schema starts with a single
genesis migration, `ferrofolio:0_genesis` (`ferrofolio/infrastructure/repository/db/versions/genesis.py`), which replaced
the migrations inherited from Finanze; a database from Finanze or from an earlier Ferrofolio build is refused with
`MigrationAheadOfTime`. A later schema change is a new migration named `ferrofolio:<n>_<topic>`, appended in
`version_registry.py` with a test; a merged migration is never edited. `infra-db` opens
it (read-only in its own tests, for reading and writing in the server) and unlocks it as Python does, with SQLCipher's `PRAGMA key` and the password as passphrase; a wrong
password is reported as a decryption error without the password in the message. It reads the applied migrations from
the `migrations` table. SQLCipher is compiled from the sources in `sqlcipher-src` and, on Linux, uses the system's
OpenSSL `libcrypto` for its ciphers, hashes and random numbers: building needs the OpenSSL headers (`libssl-dev` on
Debian and Ubuntu, which GitHub's runner has), and the binary loads `libcrypto.so.3` at run time, which the server
image's Python base already contains; the image's Rust build stage installs `libssl-dev` and `pkg-config`. The
server opens a user's database with it at a login (see [Sessions](#sessions)) while Python keeps its own connection
open; Python runs the database in WAL mode, so Rust's connection reads alongside it, and both write one transaction at
a time (see [Routes that write the database](#routes-that-write-the-database)). The fixture test checks that this build opens a database written by the Python backend's `sqlcipher3`
with the same password.

`tests/parity/generate_db_fixture.py` creates `crates/infra-db/tests/fixtures/data.db` with the Python backend's
`DBManager`, every migration applied (for now only the genesis), and records the migrations in `migrations.json`; the
Rust test opens the same file with the same password. SQLCipher salts every database, so the file differs on each run: `--check`, which CI runs,
opens it with Python and compares its migrations, version and name, with `migrations.json`, and their names with the
migrations of the current version; it does not compare the SQL of the migrations.
After adding a migration, regenerate it:

```sh
python tests/parity/generate_db_fixture.py --output crates/infra-db/tests/fixtures
```

## Running locally

```sh
cargo run --bin ferrofolio -- --port 7592 --data-dir .storage --log-dir .storage/logs --log-level DEBUG
```

The server starts `python3 ferrofolio` from the repository root; set `FERROFOLIO_PYTHON` to the interpreter of the
virtual environment if needed.

## Next steps

Open work across the project is tracked in the [GitHub issues](https://github.com/ferrofolio/ferrofolio/issues).
For the port itself:

1. Read paths, each with parity fixtures from a fixture database, following the pattern of the settings, the labels
   and the labeling rules (see [Routes that read the database](#routes-that-read-the-database)): the periodic and
   pending flows, the positions, the entities, the integrations, the transactions, the history, the money events,
   the cash flow and recurring movements, the real estate, the templates, the MCP configuration, the telemetry
   consent, the AI providers and the timelines (the reading half of the net worth timeline) are done, since slice
   P8a the exchange rates and the Euribor with the market data they fetch (see [Market data](#market-data)), and since
   P8b the instrument and crypto asset searches and the instrument prices of the gains timeline, and since P8c the
   writes of whole positions and the computing net worth timeline.
2. Rust's first write access to the database is done (slice P5, see
   [Routes that write the database](#routes-that-write-the-database)), and the writes of manual data that need no
   network and no whole position (slice P6, see [Manual data](#manual-data)); the writes of whole positions, the
   multipart forms of properties and the manual transactions that may ask an AI provider follow the same pattern.
3. The status and the login move to Rust together, once Rust is the authority on the unlock state rather than an
   observer of it; until then Python answers the status, which already decides whether Rust may read. A first port of
   the status alone (#80) was closed for this reason; its path resolution, server details and fixture generator can
   be taken from its branch `feat/rust-status` then.
4. The hardening of the sessions for access from other networks, built on the sessions Rust holds
   ([#85](https://github.com/ferrofolio/ferrofolio/issues/85)), and the web app served by the Rust binary
   ([#88](https://github.com/ferrofolio/ferrofolio/issues/88)).
