export interface LoginHandlerResult {
  success: boolean
  credentials: Record<string, string>
  flow?: "login" | "fetch"
}

export interface ExternalLoginAPI {
  requestExternalLogin(
    id: string,
    request?: {
      credentials?: Record<string, string>
      flow?: "login" | "fetch"
    },
  ): Promise<{ success: boolean }>
  onCompletedExternalLogin(
    callback: (id: string, result: LoginHandlerResult) => void,
  ): () => void
}

// No external login window is available in the browser. The seam stays for a
// later server-side sign-in of the entities with a manual setup login.
let externalLoginAPI: ExternalLoginAPI | null = null

export function getExternalLoginAPI(): ExternalLoginAPI | null {
  return externalLoginAPI
}

export function setExternalLoginAPI(api: ExternalLoginAPI | null) {
  externalLoginAPI = api
}
