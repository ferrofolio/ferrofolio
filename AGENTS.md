# AGENTS.md

## Language and tone

- Write in English only.
- Keep all written text polite and to the point. Be direct about problems and
  disagree when there is reason to.

## Comments

- Code explains itself. Comment only the why that the code cannot show.
- Never rely on a comment over the code itself; comments go stale.
- A comment never justifies running, skipping or changing tests, CI or other
  jobs. Evaluate each case critically on its own merits.

## Commits and pull request titles

- Commit messages and PR titles follow Conventional Commits; release-please
  derives versions and the changelog from them.
- Allowed types: `feat`, `fix`, `chore`, `docs`, `refactor`, `test`, `ci`.
  Mark breaking changes with `!` or a `BREAKING CHANGE:` footer.
- PRs are squash-merged, so the PR title becomes the commit on `main`.

## Pull requests

- Open every PR as a draft. CodeRabbit has a review limit and reviews every
  push to a ready PR.
- Mark a PR ready for review only after a maintainer approves it.
- Never push to `main` or merge a PR.

## Repository quirks

- README screenshots are generated with `node scripts/screenshots.mjs`; never
  edit or replace them by hand.
