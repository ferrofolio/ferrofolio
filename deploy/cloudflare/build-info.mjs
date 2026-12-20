// Prints the FERROFOLIO_BUILD_* variables for the web UI and the snapshot
// as shell exports: channel edge on main, preview with the pull request
// number on any other branch. Prints nothing outside Workers Builds, which
// leaves a dev build.
//
// Usage: eval "$(node build-info.mjs)"

const repo = process.env.FERROFOLIO_GITHUB_REPO ?? "ferrofolio/ferrofolio";
const branch = process.env.WORKERS_CI_BRANCH ?? "";
const commit = process.env.WORKERS_CI_COMMIT_SHA ?? "";

if (!branch) process.exit(0);

async function pullRequestNumber() {
  const owner = repo.split("/")[0];
  const url = `https://api.github.com/repos/${repo}/pulls?state=open&head=${encodeURIComponent(`${owner}:${branch}`)}`;
  try {
    const res = await fetch(url, {
      headers: { accept: "application/vnd.github+json", "user-agent": "ferrofolio-demo-build" },
      signal: AbortSignal.timeout(10_000),
    });
    if (!res.ok) {
      console.error(`GitHub answered ${res.status}, building without a pull request number`);
      return undefined;
    }
    const [pr] = await res.json();
    return pr?.number;
  } catch (err) {
    console.error(`Could not ask GitHub (${err}), building without a pull request number`);
    return undefined;
  }
}

const vars = {
  FERROFOLIO_BUILD_CHANNEL: branch === "main" ? "edge" : "preview",
  FERROFOLIO_BUILD_COMMIT: /^[0-9a-f]+$/i.test(commit) ? commit : "",
  FERROFOLIO_BUILD_DATE: new Date().toISOString().replace(/\.\d+Z$/, "Z"),
  FERROFOLIO_BUILD_PR: "",
};
if (branch !== "main") {
  const number = await pullRequestNumber();
  if (Number.isInteger(number)) vars.FERROFOLIO_BUILD_PR = String(number);
}

for (const [key, value] of Object.entries(vars)) {
  console.log(`export ${key}=${value}`);
}
console.error(`Build: ${vars.FERROFOLIO_BUILD_CHANNEL} ${vars.FERROFOLIO_BUILD_COMMIT.slice(0, 7)} ${vars.FERROFOLIO_BUILD_PR}`);
