export interface GitHubRelease {
  url: string
  html_url: string
  tag_name: string
  name: string
  published_at: string
  body: string
  draft?: boolean
  prerelease?: boolean
}

export interface ReleaseUpdateInfo {
  currentVersion: string
  latestVersion: string
  hasUpdate: boolean
  release: GitHubRelease | null
}
