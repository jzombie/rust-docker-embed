import { useEffect, useState } from 'react'
import {
  disposeRpc,
  initRpc,
  onChatMessage,
  onTypingChanged,
  type ChatMessage,
  type RpcStatus,
} from '../rpc'

// A typing notice counts as live for this long after it arrives.
// The sender refreshes every 2s while composing, so this only
// lapses when they stop, send, clear the draft, or close the tab.
const TYPING_TTL_MS = 4000

/**
 * Mirror the Rust service's chat state: messages arrive exclusively
 * as events (history fetch on connect, then live notifications),
 * and typing notices expire locally. The server is the source of
 * truth; this hook only reflects it.
 */
export function useChatMessages() {
  const [messages, setMessages] = useState<ChatMessage[]>([])
  const [status, setStatus] = useState<RpcStatus>('connecting')
  // author -> epoch ms of their last typing=true notice
  const [typingUsers, setTypingUsers] = useState<Record<string, number>>({})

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

  return { messages, status, typingUsers }
}
