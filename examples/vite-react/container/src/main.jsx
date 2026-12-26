import { StrictMode, useState } from 'react'
import { createRoot } from 'react-dom/client'

function App() {
  const [count, setCount] = useState(0)

  return (
    <main style={{ fontFamily: 'system-ui, sans-serif', padding: '2rem' }}>
      <h1>docker-embed + Vite + React</h1>
      <p>
        This page was built inside Docker at <code>cargo build</code> time,
        embedded into the Rust binary by docker-embed/OxDock, and is being
        served by a tiny std-only web server in that same binary. No
        Node.js, no <code>dist/</code> folder, and no Docker needed at
        runtime — try the binary on another machine.
      </p>
      <button onClick={() => setCount(count + 1)}>count is {count}</button>
    </main>
  )
}

createRoot(document.getElementById('root')).render(
  <StrictMode>
    <App />
  </StrictMode>,
)
