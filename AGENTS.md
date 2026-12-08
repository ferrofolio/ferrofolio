# AGENTS.md

Context for coding agents working on Ferrofolio. This file does not repeat the project's documentation. Read the
originals below before a change: they change over time, and they win over anything else you were told. Do not rely on
a summary or on what you remember from an earlier read.

| Read before | Original |
|---|---|
| Every change: rules, commits, pull requests, changes that need a maintainer | `.github/CONTRIBUTING.md` |
| Every change: repository layout, setup, format, lint and test commands | `docs/development.md` |
| Rust code, ported routes, parity fixtures, database | `docs/rust-backend.md` |
| Choosing the exact arguments of a check | `.github/workflows/ci.yml` |
| Understanding a review finding | `.coderabbit.yaml` |

## How agents apply the rules

- If `.github/CONTRIBUTING.md` says a change needs a maintainer's decision, stop and report it instead of deciding.
- Keep a change to one concern and as small as it can be. Format and lint only the files the change touches. Fixes in
  unrelated files are a change of their own.
- If a check fails for a reason unrelated to the change, do not fix it on the side. Report the command and its output.

## Conventions not written down elsewhere

- Every Rust file starts with `// SPDX-License-Identifier: AGPL-3.0-only`, then a `//!` module doc. A module ported
  from Python names the Python module it comes from.
- Frontend imports use the `@/` alias. UI building blocks come from the existing components in `@/components/ui`.
- Match the style of the surrounding code. Comments explain why, not what.

## This machine

- Python tools come only from the virtual environment `~/.venvs/ferrofolio`, called by path:
  `~/.venvs/ferrofolio/bin/pytest`, `~/.venvs/ferrofolio/bin/ruff`, `~/.venvs/ferrofolio/bin/python`. Never create a
  virtual environment inside the repository or a worktree.
- Write paths in the home directory as `~/…` in shell commands, never as absolute paths. Permission rules match the
  command text literally.
- The frontend needs `pnpm install --frozen-lockfile` in `frontend/app` once per worktree before its checks.
- `actionlint`, `hadolint`, `shellcheck` and `gitleaks` are installed. Run them when the change touches what they
  check.
