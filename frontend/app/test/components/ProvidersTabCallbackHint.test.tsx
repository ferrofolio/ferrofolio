import { afterEach, beforeEach, describe, expect, it, vi } from "vitest"
import { cleanup, fireEvent, render, screen } from "@testing-library/react"
import { MemoryRouter } from "react-router-dom"
import { ProvidersTab } from "@/components/integrations/ProvidersTab"
import en from "@/i18n/locales/en.json"
import {
  ExternalIntegrationStatus,
  ExternalIntegrationType,
  type ExternalIntegration,
} from "@/types"

const { state, checkStatus } = vi.hoisted(() => ({
  state: { app: {} as Record<string, unknown> },
  checkStatus: vi.fn(),
}))

vi.mock("@/i18n", () => ({ useI18n: () => ({ t: en, locale: "en-US" }) }))
vi.mock("@/context/AppContext", () => ({ useAppContext: () => state.app }))
vi.mock("@/components/ai/AIModelsCard", () => ({ AIModelsCard: () => null }))
vi.mock("@/services/api", async importOriginal => ({
  ...(await importOriginal<typeof import("@/services/api")>()),
  checkStatus,
}))

const enableBanking: ExternalIntegration = {
  id: "ENABLE_BANKING",
  name: "Enable Banking",
  type: ExternalIntegrationType.ENTITY_PROVIDER,
  status: ExternalIntegrationStatus.OFF,
  available: true,
  payload_schema: {
    application_id: "Application ID",
    private_key: "Private Key (PEM)",
  },
}

const renderWithPublicUrl = async (publicUrl: string | null | undefined) => {
  checkStatus.mockResolvedValue({ server: { publicUrl } })
  state.app = {
    externalIntegrations: [enableBanking],
    fetchExternalIntegrations: vi.fn(),
    showToast: vi.fn(),
  }
  render(
    <MemoryRouter initialEntries={["/entities?focus=ENABLE_BANKING"]}>
      <ProvidersTab />
    </MemoryRouter>,
  )
  await vi.waitFor(() => expect(checkStatus).toHaveBeenCalled())
  await Promise.resolve()
  fireEvent.click(
    await screen.findByRole("button", {
      name: en.settings.integration.ENABLE_BANKING.help,
    }),
  )
  await screen.findByText(en.settings.integration.ENABLE_BANKING.hint.title)
}

const callbackButtons = () =>
  screen.queryAllByRole("button", { name: /\/entities\/external\/callback/ })

beforeEach(() => {
  vi.clearAllMocks()
})

afterEach(() => {
  cleanup()
  vi.restoreAllMocks()
})

describe("ProvidersTab callback hint", () => {
  it.each([
    ["missing", undefined],
    ["null", null],
    ["blank", "   "],
  ])("shows no callback address when the public URL is %s", async (_, url) => {
    await renderWithPublicUrl(url)

    expect(callbackButtons()).toHaveLength(0)
    expect(screen.getByText("…")).toBeInTheDocument()
  })

  it("uses the trimmed public URL", async () => {
    await renderWithPublicUrl("  https://x.example/  ")

    expect(
      await screen.findByRole("button", {
        name: "https://x.example/api/v1/entities/external/callback",
      }),
    ).toBeInTheDocument()
    expect(screen.queryByText("…")).not.toBeInTheDocument()
  })
})
