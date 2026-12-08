---
id: rust-port
name: Rust port of the Python backend
paths:
  - "crates/**/*.rs"
---

The Rust backend ports the Python backend, which is the reference for behaviour. Read
docs/rust-backend.md for how ports and parity fixtures work.

When a module names the Python module it comes from, compare the change with that Python
code and report every difference in behaviour. A weakness the Python code shares is fixed
in Python and Rust together, never in Rust alone; suggest recording it where
docs/rust-backend.md lists the weaknesses of the Python reference.
