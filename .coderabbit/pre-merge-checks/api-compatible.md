---
id: api-compatible
name: API stays compatible
mode: error
---

Rule: "The API stays compatible" in .github/CONTRIBUTING.md. Read it there; it wins over this text.

Fail if the change removes or renames a route, a request field or a response field under
/api/v1, or changes the type of an existing field. Adding routes and optional fields passes.
