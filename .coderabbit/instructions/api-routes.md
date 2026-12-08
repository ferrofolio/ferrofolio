---
id: api-routes
name: API routes and sessions
paths:
  - "ferrofolio/infrastructure/controller/**"
  - "crates/server/src/**"
---

Every new route must require a session unless it is deliberately public. A path added to
the list of public paths needs a reason in the pull request; flag it if there is none.

Callback routes are reached by browser redirects from third parties without a session.
Check that they validate their input, and flag any redirect to a target taken from request
data without validation.
