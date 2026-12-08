---
id: migrations-immutable
name: Merged migrations are immutable
mode: error
paths:
  - "ferrofolio/infrastructure/repository/db/**"
  - "crates/infra-db/**"
---

Rule: "Merged migrations are immutable" in .github/CONTRIBUTING.md and the database
migration section of docs/development.md. Read them there; they win over this text.

Fail if the change edits or deletes a migration that exists on the base branch. Adding a
new migration that follows those documents passes.
