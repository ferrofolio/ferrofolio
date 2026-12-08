---
id: tests-not-weakened
name: Tests are not weakened
mode: error
---

Rule: "Tests are not weakened" in .github/CONTRIBUTING.md. Read it there; it wins over this text.

Fail if the change deletes or skips a test, or loosens an assertion, for code that still
exists, and the pull request description does not explain why the test was wrong.
Removing tests together with the code they cover passes.
