# AGENTS.md

## Language and tone

- Code, comments, commits, pull requests and documentation are in English.
- Text in the web UI is written in English inside `t!("…")`, with its German
  translation in `web/locales/de.json`. Messages of the backend are in English;
  the web UI translates them in `web/src/problem.rs`.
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
- Types: `feat`, `fix`, `perf`, `revert`, `docs`, `refactor`, `test`, `build`,
  `ci`, `chore`, `style`, optionally with a scope (`fix(web): …`). Mark
  breaking changes with `!` or a `BREAKING CHANGE:` footer.
- PRs are squash-merged with the PR title as the commit on `main`, and a CI
  check enforces the format of the title.

## Pull requests

- Open every PR as a draft and mark it ready for review only after a
  maintainer approves it.
- Never push to `main` or merge a PR.

## Repository quirks

- README screenshots are generated with `node scripts/screenshots.mjs` from a
  new, empty install, never from the demo (setup in the script's header); never
  edit or replace them by hand.
- Put `[skip preview]` in the commit subject when a source change has no
  visible effect, such as removed comments; Cloudflare then skips the preview
  build. Leave it out if the push also contains changes worth previewing.
