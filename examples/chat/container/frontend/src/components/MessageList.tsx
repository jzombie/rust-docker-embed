import type { RefObject } from 'react'
import type { ChatMessage } from '../rpc'
import { MessageItem } from './MessageItem'

export function MessageList({
  messages,
  listRef,
}: {
  messages: ChatMessage[]
  listRef: RefObject<HTMLDivElement | null>
}) {
  return (
    <div className="messages" ref={listRef}>
      {messages.length === 0 ? (
        <p className="read-the-docs">No messages yet. Say hello.</p>
      ) : (
        messages.map((message) => (
          <MessageItem key={message.seq} message={message} />
        ))
      )}
    </div>
  )
}
