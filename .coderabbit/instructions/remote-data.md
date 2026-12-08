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
failures must become typed errors and must not abort a whole fetch. Flag any call that
could move money or place an order, and any log or error message that could contain a
credential, token or account identifier.
