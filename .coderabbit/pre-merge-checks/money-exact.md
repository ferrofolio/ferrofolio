---
id: money-exact
name: Money is exact
mode: error
---

Rule: "Money is never a float" in .github/CONTRIBUTING.md. Read it there; it wins over this text.

Fail if the change stores, computes or compares a monetary amount with a binary floating
point type. Converting to a float only to serialise a response at the API boundary passes.
