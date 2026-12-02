import { afterEach, describe, expect, it, vi } from "vitest"
import { fetchLatestRelease, getReleaseUpdateInfo } from "@/utils/releaseUtils"

const RELEASES_URL =
  "https://api.github.com/repos/ferrofolio/ferrofolio/releases"

const release = (tag: string, overrides: Record<string, unknown> = {}) => ({
  url: `${RELEASES_URL}/${tag}`,
  html_url: `https://github.com/ferrofolio/ferrofolio/releases/tag/${tag}`,
  tag_name: tag,
  name: tag,
  published_at: "2026-01-01T00:00:00Z",
  body: "",
  draft: false,
  prerelease: false,
  ...overrides,
})

const mockFetch = (response: Partial<Response>) => {
  const fetchMock = vi.fn().mockResolvedValue(response)
  vi.stubGlobal("fetch", fetchMock)
  return fetchMock
}

afterEach(() => {
  vi.unstubAllGlobals()
  vi.restoreAllMocks()
})

describe("fetchLatestRelease", () => {
  it("reads the releases of the Ferrofolio repository", async () => {
    const fetchMock = mockFetch({
      ok: true,
      json: async () => [release("v1.2.0")],
    })

    await expect(fetchLatestRelease()).resolves.toMatchObject({
      tag_name: "v1.2.0",
    })
    expect(fetchMock).toHaveBeenCalledWith(RELEASES_URL)
  })

  it("skips drafts and prereleases", async () => {
    mockFetch({
      ok: true,
      json: async () => [
        release("v2.0.0", { draft: true }),
        release("v1.3.0-rc1", { prerelease: true }),
        release("v1.2.0"),
      ],
    })

    await expect(fetchLatestRelease()).resolves.toMatchObject({
      tag_name: "v1.2.0",
    })
  })

  it("returns null quietly while there are no releases", async () => {
    const consoleError = vi.spyOn(console, "error")
    mockFetch({ ok: true, json: async () => [] })

    await expect(fetchLatestRelease()).resolves.toBeNull()
    expect(consoleError).not.toHaveBeenCalled()
  })

  it("returns null quietly when the repository is not found", async () => {
    const consoleError = vi.spyOn(console, "error")
    mockFetch({ ok: false, status: 404, json: async () => ({}) })

    await expect(fetchLatestRelease()).resolves.toBeNull()
    expect(consoleError).not.toHaveBeenCalled()
  })

  it("returns null when the request fails", async () => {
    vi.stubGlobal("fetch", vi.fn().mockRejectedValue(new Error("offline")))

    await expect(fetchLatestRelease()).resolves.toBeNull()
  })
})

describe("getReleaseUpdateInfo", () => {
  it("reports no update while there are no releases", async () => {
    mockFetch({ ok: true, json: async () => [] })

    await expect(getReleaseUpdateInfo()).resolves.toMatchObject({
      hasUpdate: false,
      release: null,
    })
  })
})
