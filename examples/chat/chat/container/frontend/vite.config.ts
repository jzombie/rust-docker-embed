import react from '@vitejs/plugin-react'
import { defineConfig } from 'vite'

// Set by the Rust binary's dev (debug-build) mode (see src/main.rs): the browser must
// connect its HMR WebSocket back to the public Rust port, which proxies
// the upgrade through to this dev server.
const hmrClientPort = Number(process.env.VITE_HMR_CLIENT_PORT)
const hasHmrClientPort = Number.isInteger(hmrClientPort) && hmrClientPort > 0

// Relative base ('./') so the built assets work wherever the host binary
// serves them from: at the server root today, under a sub-path tomorrow.
export default defineConfig({
  base: './',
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
