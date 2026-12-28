import { defineConfig } from 'vite'
import react from '@vitejs/plugin-react'

// Set by the Rust binary's dev (debug-build) mode via
// docker-embed-vite-dev-service (see src/main.rs): the browser must
// connect its HMR WebSocket back to the public Rust port, which
// proxies the upgrade through to this dev server.
const hmrClientPort = Number(process.env.VITE_HMR_CLIENT_PORT)
const hasHmrClientPort = Number.isInteger(hmrClientPort) && hmrClientPort > 0

export default defineConfig({
  plugins: [react()],
  server: {
    ...(hasHmrClientPort ? { hmr: { clientPort: hmrClientPort } } : {}),
    watch: {
      // Docker bind mounts (especially on macOS) don't always deliver
      // native file events; the dev container opts into polling.
      usePolling: process.env.VITE_USE_POLLING === '1',
    },
  },
})
