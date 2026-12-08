---
id: remote-data
name: Data from banks, brokers and markets
paths:
  - "ferrofolio/infrastructure/client/**"
  - "crates/connector-*/**"
  - "crates/infra-http/**"
  - "crates/infra-market/**"
---

Responses from banks, brokers and other remote services are untrusted input. Parsing
failures must become typed errors instead of panics or unhandled exceptions. A typed
error may fail the whole fetch; skipping a failed item instead must not lose data. Flag
any call that could move money or place an order, and any log or error message that
could contain a credential, token or account identifier.
