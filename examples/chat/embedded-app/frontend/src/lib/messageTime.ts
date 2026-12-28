import type { ChatMessage } from '../rpc'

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

export function formatMessageTime(message: ChatMessage): string {
  const date = serverLocalDate(message)
  const hours = date.getUTCHours()
  const hour12 = hours % 12 === 0 ? 12 : hours % 12
  const minute = String(date.getUTCMinutes()).padStart(2, '0')
  return `${hour12}:${minute} ${hours < 12 ? 'AM' : 'PM'}`
}

export function formatMessageTimestamp(message: ChatMessage): string {
  const date = serverLocalDate(message)
  const hours = date.getUTCHours()
  const hour12 = hours % 12 === 0 ? 12 : hours % 12
  const minute = String(date.getUTCMinutes()).padStart(2, '0')
  const second = String(date.getUTCSeconds()).padStart(2, '0')
  const ampm = hours < 12 ? 'AM' : 'PM'
  return `${date.getUTCMonth() + 1}/${date.getUTCDate()}/${date.getUTCFullYear()}, ${hour12}:${minute}:${second} ${ampm}`
}
