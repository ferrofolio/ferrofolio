# Contributing to Ferrofolio

Thanks for your interest in contributing to **Ferrofolio**, the self-hosted personal finance and net worth tracker!

Ferrofolio is an independent fork of [Finanze](https://github.com/finanze/finanze). All project communication, code
comments, identifiers, commit messages, pull requests and documentation are written in English. Only the locale files
under `frontend/app/src/i18n/locales` are in other languages.

## Getting Started

See the [developer guide](../docs/development.md) for complete setup instructions (backend and frontend), and
[rust-backend.md](../docs/rust-backend.md) before you port a route to Rust.

## Ways to Contribute

- **Report bugs:** Use the [bug report template](ISSUE_TEMPLATE/bug_report.md).
- **Request features:** Use the [feature request template](ISSUE_TEMPLATE/feature_request.md).
- **Add connectors:** Add support for new banks, financial entities, crypto exchanges, or blockchain networks.
- **Improve codebase:** Submit fixes, refactors, and performance improvements via Pull Requests.
- **Pick up open work:** Planned and open work is tracked in the
  [GitHub issues](https://github.com/ferrofolio/ferrofolio/issues).

---

## Licensing of Contributions

Ferrofolio is licensed under the [AGPL-3.0](../LICENSE). Contributions are accepted under the same license
("inbound = outbound"): by opening a pull request you agree that your contribution is licensed under the AGPL-3.0.

There is **no contributor license agreement** and no sign-off requirement. You keep the copyright in your work and
grant nobody the right to relicense it.

---

## Pull Request Guidelines

1. **Branching:** Fork the repository and create a descriptive branch from `develop` (e.g., `feat/super-cool` or
   `fix/sync-error`). Keep each pull request to one concern.
2. **Commits:** Follow [Conventional Commits](https://www.conventionalcommits.org/) (`feat:`, `fix:`, `docs:`,
   `chore:`, `ci:`, `refactor:`, `test:`, with an optional scope such as `feat(i18n):`). The subject is in the
   imperative, without a trailing period. Commits and pull request descriptions may carry trailers such as
   `Co-authored-by` or `Signed-off-by`, and a line crediting a tool that helped write the change. A sign-off is not
   required.
3. **Code Style & Formatting:**
   - **Backend:** Run `ruff format` and `ruff check`.
   - **Rust:** Run `cargo fmt --all` and `cargo clippy --workspace --all-targets -- -D warnings`.
   - **Frontend:** Run `pnpm format` and `pnpm lint`.
   - More on this in the [developer guide](../docs/development.md#format-and-lint).
4. **Testing:**
   - Add unit or integration tests in `tests/` (Python), next to the Rust code, or in `frontend/app` for new features
     and infrastructure adapters.
   - Ensure all tests pass: `pytest` (Python backend), `cargo test --workspace` (Rust backend) and `pnpm test` (frontend).
   - Run `scripts/ci-local.sh` before opening a pull request. It runs the CI checks that apply to your change in
     containers, `--all` runs every one (needs Docker or Podman). If a job fails only because of your local
     environment, name it in the pull request with the reason.
   - More on this in the [developer guide](../docs/development.md#ci-checks).
5. **Submit:** Open the Pull Request against the `develop` branch with a description of what changed and why, and
   address every review comment by fixing it or explaining why not. A maintainer merges.

## Rules for Every Change

- **Money is never a float.** Use `Dezimal` (`ferrofolio/domain/dezimal.py`, in Rust `core_domain::Dezimal`). Amounts
  become JSON numbers only when a response is serialised.
- **Rust code does not panic.** No `unwrap`, `expect`, `panic!` or `unsafe` outside tests.
- **SQL uses bound parameters.** Never build statements with string formatting.
- **No secrets in output.** Credentials, tokens, session payloads and IBANs must not appear in logs, error messages,
  test fixtures or commits.
- **Connectors are read-only.** No call that could move money or place an order.
- **Ported routes keep their behaviour,** proven by parity fixtures recorded from the Python route, see
  [rust-backend.md](../docs/rust-backend.md).
- **The API stays compatible.** Changes under `/api/v1` are additive.
- **Merged migrations are immutable.** Never edit a migration once it is merged; add a new
  `ferrofolio:<n>_<topic>` migration with a test instead, see the
  [developer guide](../docs/development.md#database-migrations).
- **Tests are not weakened.** Do not delete tests or loosen assertions to make a change pass.
- **Layers are respected.** `domain` and `application` do not import from `infrastructure`.
- **User-facing text goes through i18n.** A new key is added to every locale file.
- **New dependencies need a reason,** stated in the pull request. No new requests to services under `finanze.me`.

Changes to authentication, sessions, CORS, cryptography and the backup format, database migrations, money arithmetic
and rounding, the handling of bank or broker credentials, or licensing and attributions need a maintainer's decision.
Point them out in the pull request.

---

## Reporting Security Issues

Please **do not** open public GitHub issues for security vulnerabilities. Instead, follow our [Security Policy](SECURITY.md) to report them responsibly.
