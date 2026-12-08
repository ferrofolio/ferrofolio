---
id: ci-workflows
name: CI workflows
paths:
  - ".github/workflows/**"
---

Jobs run with read-only token permissions unless the job states why it needs more.
Third-party actions are pinned to a full commit SHA. Flag `pull_request_target`, and any
step that exposes secrets to code from a pull request or interpolates untrusted event data
into a shell command.
