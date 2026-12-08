---
id: no-secrets
name: No secrets or personal data
mode: error
---

Rule: "No secrets in output" in .github/CONTRIBUTING.md. Read it there; it wins over this text.

Fail if the change adds a credential, API key, token, private key, session payload, or a
real IBAN, account number, phone number or personal name to code, tests, fixtures, logs or
documentation. Obvious placeholders and values generated for tests pass.
