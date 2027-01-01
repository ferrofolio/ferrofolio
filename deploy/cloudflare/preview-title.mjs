// Tells preview builds apart in the browser tab and on the home screen: on a
// branch other than main, the page title and the name of the installed app
// become "ferrofolio · PR 26 · <PR title>" (or the branch name when no open
// pull request is found), and the icon is labelled "PR 26". Production keeps
// "ferrofolio".
//
// Usage: node preview-title.mjs <index.html>

import { readFile, writeFile } from "node:fs/promises";
import { dirname, join } from "node:path";

const BASE = "ferrofolio";
const repo = process.env.FERROFOLIO_GITHUB_REPO ?? "ferrofolio/ferrofolio";
const branch = process.env.WORKERS_CI_BRANCH ?? "";
const file = process.argv[2];

if (!branch || branch === "main") process.exit(0);

async function openPullRequest() {
  const owner = repo.split("/")[0];
  const url = `https://api.github.com/repos/${repo}/pulls?state=open&head=${encodeURIComponent(`${owner}:${branch}`)}`;
  try {
    const res = await fetch(url, {
      headers: { accept: "application/vnd.github+json", "user-agent": "ferrofolio-demo-build" },
      signal: AbortSignal.timeout(10_000),
    });
    if (!res.ok) {
      console.warn(`GitHub answered ${res.status}, using the branch name`);
      return undefined;
    }
    const [pr] = await res.json();
    return pr;
  } catch (err) {
    console.warn(`Could not ask GitHub (${err}), using the branch name`);
    return undefined;
  }
}

function escapeHtml(text) {
  return text.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;");
}

const pr = await openPullRequest();
const title = pr ? `${BASE} · PR ${pr.number} · ${pr.title}` : `${BASE} · ${branch}`;

const html = await readFile(file, "utf8");
const updated = html.replace(/<title>[^<]*<\/title>/, () => `<title>${escapeHtml(title)}</title>`);
if (updated === html) throw new Error(`No <title> found in ${file}`);
await writeFile(file, updated);

const manifestFile = join(dirname(file), "manifest.webmanifest");
const manifest = JSON.parse(await readFile(manifestFile, "utf8"));
manifest.name = title;
manifest.short_name = pr ? `PR ${pr.number}` : branch;
await writeFile(manifestFile, JSON.stringify(manifest, null, 2));

console.log(`Page title: ${title}`);
