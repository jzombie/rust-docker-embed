// Browser-side glue between the page's WebSocket and the Rust/WASM
// Muxio client (embedded-app/wasm-client).
//
// The browser owns the socket; Muxio's WASM static bridge expects
// JavaScript to pump bytes both ways:
//   WASM -> network: it calls the global `static_muxio_write_bytes_uint8`,
//                    which we define to `socket.send(...)` *before*
//                    instantiating the module (imports resolve then).
//   network -> WASM: every socket message is handed to
//                    `static_muxio_read_bytes_uint8`, with the
//                    connect/disconnect exports fired on open/close.
//
// The socket connects same-origin to /rpc: in production the Rust
// binary serves it; in dev (debug-build) mode the binary intercepts /rpc
// locally instead of proxying it to Vite (see src/app.rs).
//
// Chat events are server-to-client RPC calls: the WASM client
// registers a handler for ChatMessageNotification at init and
// forwards each one to the `on_chat_message` global defined below.
// React subscribes through `onChatMessage`. History after a
// (re)connect comes from a plain GetRecentMessages call.

import initWasm, {
  fetch_recent_messages,
  generate_username,
  init_muxio_client,
  send_chat_message,
  set_typing,
  static_muxio_handle_connect,
  static_muxio_handle_disconnect,
  static_muxio_read_bytes_uint8,
} from './wasm/docker_embed_chat_example_wasm_client.js'

const RPC_PATH = '/rpc'
const RECENT_MESSAGE_LIMIT = 100
const RECONNECT_DELAY_MS = 1000

export type RpcStatus = 'connecting' | 'connected' | 'error'

export interface ChatMessage {
  seq: number
  author: string
  text: string
  /** Server-stamped send time (Unix ms). */
  sent_at_ms: number
  /**
   * The server's UTC offset (minutes east of UTC) at send time.
   * Render `sent_at_ms` shifted by this offset so every client
   * shows the same server-local wall-clock time.
   */
  server_utc_offset_minutes: number
}

export interface TypingNotice {
  author: string
  typing: boolean
}

let socket: WebSocket | undefined
let wasmReady = false
let disposed = false

// Init is ref-counted and generation-guarded: React StrictMode in
// dev mounts effects twice (mount -> cleanup -> mount), and a naive
// init would open two sockets per page feeding the one WASM client
// singleton, splitting RPC responses across server handles. Here:
// dispose only tears down at refcount zero, and a stale generation
// (a cleanup that landed while init was still awaiting) aborts
// before it can open a second socket.
let refCount = 0
let initGeneration = 0
let initPromise: Promise<void> | null = null

const chatListeners = new Set<(message: ChatMessage) => void>()
const typingListeners = new Set<(notice: TypingNotice) => void>()

/** Subscribe to typing notices pushed by the Rust service. */
export function onTypingChanged(
  listener: (notice: TypingNotice) => void,
): () => void {
  typingListeners.add(listener)
  return () => {
    typingListeners.delete(listener)
  }
}

/** Subscribe to chat messages pushed by the Rust service. */
export function onChatMessage(
  listener: (message: ChatMessage) => void,
): () => void {
  chatListeners.add(listener)
  return () => {
    chatListeners.delete(listener)
  }
}

export function initRpc(
  onStatus: (status: RpcStatus) => void,
): Promise<void> {
  refCount++
  if (!initPromise) {
    const generation = ++initGeneration
    initPromise = doInit(onStatus, generation).catch((err) => {
      if (generation === initGeneration) initPromise = null
      throw err
    })
  }
  return initPromise
}

async function doInit(
  onStatus: (status: RpcStatus) => void,
  generation: number,
): Promise<void> {
  disposed = false
  onStatus('connecting')

  // These globals must exist before the WASM module is instantiated:
  // its imports resolve at instantiation time. (on_chat_message is
  // only *called* later, but defining both up front keeps it simple.)
  const globals = globalThis as unknown as Record<string, unknown>
  globals.static_muxio_write_bytes_uint8 = (data: Uint8Array<ArrayBuffer>) => {
    if (socket?.readyState === WebSocket.OPEN) {
      socket.send(data)
    }
  }
  globals.on_chat_message = (
    seq: number,
    author: string,
    text: string,
    sent_at_ms: number,
    server_utc_offset_minutes: number,
  ) => {
    const message = { seq, author, text, sent_at_ms, server_utc_offset_minutes }
    chatListeners.forEach((listener) => listener(message))
  }
  globals.on_typing_changed = (author: string, typing: boolean) => {
    typingListeners.forEach((listener) => listener({ author, typing }))
  }

  await initWasm()
  if (generation !== initGeneration) return
  await init_muxio_client()
  if (generation !== initGeneration) return
  wasmReady = true
  connect(onStatus)
}

function connect(onStatus: (status: RpcStatus) => void): void {
  const protocol = location.protocol === 'https:' ? 'wss:' : 'ws:'
  const ws = new WebSocket(`${protocol}//${location.host}${RPC_PATH}`)
  socket = ws
  ws.binaryType = 'arraybuffer'

  ws.onopen = () => {
    if (wasmReady && socket === ws) {
      void static_muxio_handle_connect().then(() => {
        if (socket !== ws) return
        onStatus('connected')
        // Catch up on anything sent while we were away. Live
        // messages arrive as server-to-client RPC calls on this
        // same socket (handler registered at init). The UI dedupes
        // by seq, so overlap between history and live is harmless.
        void fetch_recent_messages(RECENT_MESSAGE_LIMIT).catch((err) =>
          console.warn('fetching chat history failed', err),
        )
      })
    }
  }
  ws.onmessage = (event) => {
    void static_muxio_read_bytes_uint8(
      new Uint8Array(event.data as ArrayBuffer),
    )
  }
  ws.onerror = () => {
    if (socket === ws) onStatus('error')
  }
  ws.onclose = () => {
    void static_muxio_handle_disconnect()
    // Ignore closes from sockets we have already replaced (e.g. the
    // first mount under React StrictMode's double-effect in dev).
    if (!disposed && socket === ws) {
      onStatus('connecting')
      setTimeout(() => connect(onStatus), RECONNECT_DELAY_MS)
    }
  }
}

/** Ask the Rust service to generate a username for this tab. */
export async function generateUsername(): Promise<string> {
  return generate_username()
}

/** Report typing state; the service relays it to everyone else. */
export async function sendTyping(
  author: string,
  typing: boolean,
): Promise<void> {
  await set_typing(author, typing)
}

/** Send a chat message via the Rust service; resolves with its seq. */
export async function sendChatMessage(
  author: string,
  text: string,
): Promise<number> {
  return send_chat_message(author, text)
}

export function disposeRpc(): void {
  refCount = Math.max(0, refCount - 1)
  if (refCount > 0) return
  disposed = true
  initGeneration++
  initPromise = null
  socket?.close()
  socket = undefined
}
