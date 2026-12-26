import { useEffect, useRef, useState } from 'react'
import reactLogo from './assets/react.svg'
import {
  disposeRpc,
  generateUsername,
  initRpc,
  onChatMessage,
  onTypingChanged,
  sendChatMessage,
  sendTyping,
  type ChatMessage,
  type RpcStatus,
} from './rpc'
import './App.css'

const DEFAULT_AUTHOR_NAME = 'anon'
// Usernames are tab-scoped: sessionStorage survives a reload of this
// tab, but other tabs do not share it (unlike localStorage), so each
// tab can keep its own author name.
const AUTHOR_SESSION_STORAGE_KEY = 'muxio-chat-author-session'
const AUTHOR_NAME_MAX_LENGTH = 32
const MESSAGE_TEXT_MAX_LENGTH = 500
// A typing notice counts as live for this long after it arrives.
// The sender refreshes every 2s while composing, so this only
// lapses when they stop, send, clear the draft, or close the tab.
const TYPING_TTL_MS = 4000
const TYPING_REFRESH_MS = 2000

function normalizeAuthorName(value: string): string {
  return value.trim() || DEFAULT_AUTHOR_NAME
}

function loadStoredAuthorName(): string | null {
  try {
    const stored =
      sessionStorage.getItem(AUTHOR_SESSION_STORAGE_KEY)?.trim() ?? ''
    return stored ? stored : null
  } catch {
    return null
  }
}

function saveAuthorName(value: string): void {
  try {
    sessionStorage.setItem(AUTHOR_SESSION_STORAGE_KEY, value)
  } catch {
    // Storage may be unavailable; the in-memory name still works for
    // the lifetime of this page load.
  }
}

// Render the server-local wall-clock time for a message. The server
// stamps both the epoch instant and its own UTC offset; shifting the
// instant by that offset and reading UTC components gives the
// server's local time, identical in every browser regardless of the
// viewer's timezone. (Converting with the viewer's own timezone
// would make the same message show completely different times on
// clients in different zones.)
function serverLocalDate(message: ChatMessage): Date {
  return new Date(
    message.sent_at_ms + message.server_utc_offset_minutes * 60_000,
  )
}

function formatMessageTime(message: ChatMessage): string {
  const date = serverLocalDate(message)
  const hours = date.getUTCHours()
  const hour12 = hours % 12 === 0 ? 12 : hours % 12
  const minute = String(date.getUTCMinutes()).padStart(2, '0')
  return `${hour12}:${minute} ${hours < 12 ? 'AM' : 'PM'}`
}

function formatMessageTimestamp(message: ChatMessage): string {
  const date = serverLocalDate(message)
  const hours = date.getUTCHours()
  const hour12 = hours % 12 === 0 ? 12 : hours % 12
  const minute = String(date.getUTCMinutes()).padStart(2, '0')
  const second = String(date.getUTCSeconds()).padStart(2, '0')
  const ampm = hours < 12 ? 'AM' : 'PM'
  return `${date.getUTCMonth() + 1}/${date.getUTCDate()}/${date.getUTCFullYear()}, ${hour12}:${minute}:${second} ${ampm}`
}

function App() {
  // Messages arrive exclusively as events from the Rust service
  // (history fetch on connect, then live notifications). This
  // component only mirrors them; the server is the source of truth.
  const [messages, setMessages] = useState<ChatMessage[]>([])
  const [status, setStatus] = useState<RpcStatus>('connecting')
  const [author, setAuthor] = useState(
    () => loadStoredAuthorName() ?? DEFAULT_AUTHOR_NAME,
  )
  const [draft, setDraft] = useState('')
  const [sending, setSending] = useState(false)
  const [sendError, setSendError] = useState<string | null>(null)
  // author -> epoch ms of their last typing=true notice
  const [typingUsers, setTypingUsers] = useState<Record<string, number>>({})
  const listRef = useRef<HTMLDivElement>(null)
  const typingSentRef = useRef(false)
  const typingLastSentRef = useRef(0)
  const usernameGenerationRequestedRef = useRef(false)
  const authorRef = useRef(author)
  authorRef.current = author

  useEffect(() => {
    const offChat = onChatMessage((message) => {
      setMessages((prev) => {
        // History fetch and live notifications can overlap around
        // (re)connect; dedupe by seq and keep seq order.
        if (prev.some((m) => m.seq === message.seq)) return prev
        return [...prev, message].sort((a, b) => a.seq - b.seq)
      })
    })
    const offTyping = onTypingChanged(({ author: who, typing }) => {
      setTypingUsers((prev) => {
        if (!typing) {
          if (!(who in prev)) return prev
          const next = { ...prev }
          delete next[who]
          return next
        }
        return { ...prev, [who]: Date.now() }
      })
    })
    let cancelled = false
    initRpc((next) => {
      if (!cancelled) setStatus(next)
    }).catch(() => {
      if (!cancelled) setStatus('error')
    })
    return () => {
      cancelled = true
      offChat()
      offTyping()
      disposeRpc()
    }
  }, [])

  // Expire stale typing notices (sender stopped typing, sent, or
  // closed the tab without a final typing=false).
  useEffect(() => {
    const timer = setInterval(() => {
      const cutoff = Date.now() - TYPING_TTL_MS
      setTypingUsers((prev) => {
        const entries = Object.entries(prev).filter(([, at]) => at > cutoff)
        return entries.length === Object.keys(prev).length
          ? prev
          : Object.fromEntries(entries)
      })
    }, 1000)
    return () => clearInterval(timer)
  }, [])

  // A tab with no saved author name asks the Rust service to
  // generate one (once, when first connected), then keeps it in
  // sessionStorage like any other per-tab name. If the user typed
  // a name while the request was in flight, their input wins.
  useEffect(() => {
    if (status !== 'connected' || usernameGenerationRequestedRef.current) {
      return
    }
    if (loadStoredAuthorName() !== null) return
    usernameGenerationRequestedRef.current = true
    void generateUsername()
      .then((name) => {
        const generated = name.trim()
        if (!generated) return
        if (loadStoredAuthorName() !== null) return
        const current = authorRef.current.trim()
        if (current && current !== DEFAULT_AUTHOR_NAME) return
        saveAuthorName(generated)
        setAuthor(generated)
      })
      .catch(() => undefined)
  }, [status])

  useEffect(() => {
    const el = listRef.current
    if (el) el.scrollTop = el.scrollHeight
  }, [messages])

  const reportTyping = (typing: boolean) => {
    typingSentRef.current = typing
    typingLastSentRef.current = typing ? Date.now() : 0
    void sendTyping(normalizeAuthorName(authorRef.current), typing).catch(
      () => undefined,
    )
  }

  const onDraftChange = (value: string) => {
    setDraft(value)
    if (value.trim()) {
      if (
        !typingSentRef.current ||
        Date.now() - typingLastSentRef.current > TYPING_REFRESH_MS
      ) {
        reportTyping(true)
      }
    } else if (typingSentRef.current) {
      reportTyping(false)
    }
  }

  const onAuthorChange = (value: string) => {
    // Stop announcing typing under the old name, if we were.
    if (typingSentRef.current) {
      void sendTyping(normalizeAuthorName(authorRef.current), false).catch(
        () => undefined,
      )
      typingSentRef.current = false
      typingLastSentRef.current = 0
    }
    saveAuthorName(value)
    setAuthor(value)
  }

  const onSubmit = async (event: React.FormEvent) => {
    event.preventDefault()
    const text = draft.trim()
    if (!text || sending) return
    const name = normalizeAuthorName(author)
    saveAuthorName(name)
    setSending(true)
    setSendError(null)
    try {
      // The message comes back through the notification path (to us
      // and to everyone else); sending only needs the call to succeed.
      await sendChatMessage(name, text)
      setDraft('')
      if (typingSentRef.current) reportTyping(false)
    } catch {
      setSendError('send failed: is the Rust service reachable?')
    } finally {
      setSending(false)
    }
  }

  const typingNames = Object.keys(typingUsers)
  const typingLabel =
    typingNames.length === 0
      ? ''
      : typingNames.length === 1
        ? `${typingNames[0]} is typing…`
        : typingNames.length === 2
          ? `${typingNames[0]} and ${typingNames[1]} are typing…`
          : `${typingNames[0]} +${typingNames.length - 1} are typing…`

  return (
    <>
      <div>
        <a href="https://react.dev" target="_blank" rel="noreferrer">
          <img src={reactLogo} className="logo react" alt="React logo" />
        </a>
      </div>
      <h1>Muxio chat, in one Rust binary</h1>
      <p className="read-the-docs">
        Rust service status: <code>{status}</code>. Open this page in a
        second browser or tab and send a message: it appears here live,
        delivered by a server-to-client Muxio RPC call.
      </p>

      <div className="chat">
        <div className="messages" ref={listRef}>
          {messages.length === 0 ? (
            <p className="read-the-docs">No messages yet. Say hello.</p>
          ) : (
            messages.map((message) => (
              <p className="message" key={message.seq}>
                <span className="seq">#{message.seq}</span>{' '}
                <strong>{message.author}:</strong> {message.text}
                <span
                  className="time"
                  title={formatMessageTimestamp(message)}
                >
                  {formatMessageTime(message)}
                </span>
              </p>
            ))
          )}
        </div>

        <p className="typing-indicator" aria-live="polite">
          {typingLabel}
        </p>

        <form className="chat-form" onSubmit={(e) => void onSubmit(e)}>
          <input
            aria-label="Your name"
            value={author}
            onChange={(e) => onAuthorChange(e.target.value)}
            placeholder="name"
            maxLength={AUTHOR_NAME_MAX_LENGTH}
          />
          <input
            aria-label="Message"
            value={draft}
            onChange={(e) => onDraftChange(e.target.value)}
            onBlur={() => {
              if (typingSentRef.current) reportTyping(false)
            }}
            placeholder="Type a message and press Enter"
            maxLength={MESSAGE_TEXT_MAX_LENGTH}
          />
          <button
            type="submit"
            disabled={status !== 'connected' || sending || !draft.trim()}
          >
            Send
          </button>
        </form>
        {sendError && <p className="read-the-docs">{sendError}</p>}
      </div>

      <p className="read-the-docs">
        Built by Vite <em>inside Docker</em> during <code>cargo build</code>,
        embedded by <code>docker_embed!</code>, and talking Muxio RPC to the
        Rust service in the same binary. Edit{' '}
        <code>container/frontend/src/App.tsx</code> and run{' '}
        <code>cargo run</code> (a debug build) to see changes live-reload.
      </p>
    </>
  )
}

export default App
