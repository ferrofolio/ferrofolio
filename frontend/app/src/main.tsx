import React from "react"
import { createRoot } from "react-dom/client"
import { HashRouter } from "react-router-dom"
import App from "./App"
import "./index.css"
import { AppProvider } from "@/context/AppContext"
import { I18nProvider } from "@/i18n"
import { ThemeProvider } from "@/context/ThemeContext"
import { AuthProvider } from "@/context/AuthContext"
import { DataDisplayModeProvider } from "@/context/DataDisplayModeContext"
import { ErrorBoundary } from "@/components/ErrorBoundary"
import { initTelemetry } from "@/lib/telemetry"
import { registerServiceWorker } from "@/lib/serviceWorker"
import { ServiceWorkerUpdatePrompt } from "@/components/ServiceWorkerUpdatePrompt"

async function bootstrap(): Promise<void> {
  await initTelemetry().catch(console.error)

  createRoot(document.getElementById("root")!).render(
    <HashRouter>
      <ThemeProvider>
        <DataDisplayModeProvider>
          <I18nProvider>
            <ErrorBoundary scope="app">
              <AuthProvider>
                <AppProvider>
                  <App />
                </AppProvider>
              </AuthProvider>
              <ServiceWorkerUpdatePrompt />
            </ErrorBoundary>
          </I18nProvider>
        </DataDisplayModeProvider>
      </ThemeProvider>
    </HashRouter>,
  )

  if (import.meta.env.PROD) {
    registerServiceWorker().catch(console.error)
  }
}

bootstrap()
