import type { ChatMessage } from '../rpc'
import { formatMessageTime, formatMessageTimestamp } from '../lib/messageTime'

export function MessageItem({ message }: { message: ChatMessage }) {
  return (
    <p className="message">
      <span className="seq">#{message.seq}</span>{' '}
      <strong>{message.author}:</strong> {message.text}
      <span className="time" title={formatMessageTimestamp(message)}>
        {formatMessageTime(message)}
      </span>
    </p>
  )
}
