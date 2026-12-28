import { useEffect, useRef, useState } from 'react'
import { sendChatMessage } from './rpc'
import {
  normalizeAuthorName,
  saveAuthorName,
} from './lib/authorName'
import { useAuthorName } from './hooks/useAuthorName'
import { useChatMessages } from './hooks/useChatMessages'
import { useTypingReporter } from './hooks/useTypingReporter'
import { ChatForm } from './components/ChatForm'
import { ChatHeader } from './components/ChatHeader'
import { MessageList } from './components/MessageList'
import { TypingIndicator } from './components/TypingIndicator'
import './App.css'

function App() {
  const { messages, status, typingUsers } = useChatMessages()
  const { author, authorRef, changeAuthor } = useAuthorName(status)
  const typing = useTypingReporter(authorRef)
  const [draft, setDraft] = useState('')
  const [sending, setSending] = useState(false)
  const [sendError, setSendError] = useState<string | null>(null)
  const listRef = useRef<HTMLDivElement>(null)

  useEffect(() => {
    const el = listRef.current
    if (el) el.scrollTop = el.scrollHeight
  }, [messages])

  const onDraftChange = (value: string) => {
    setDraft(value)
    typing.noteDraft(value)
  }

  const onAuthorChange = (value: string) => {
    // Stop announcing typing under the old name, if we were.
    typing.stopTyping()
    changeAuthor(value)
  }

  const onSubmit = async () => {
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
      typing.stopTyping()
    } catch {
      setSendError('send failed: is the Rust service reachable?')
    } finally {
      setSending(false)
    }
  }

  return (
    <>
      <ChatHeader status={status} />

      <div className="chat">
        <MessageList messages={messages} listRef={listRef} />

        <TypingIndicator typingUsers={typingUsers} />

        <ChatForm
          author={author}
          draft={draft}
          status={status}
          sending={sending}
          sendError={sendError}
          onAuthorChange={onAuthorChange}
          onDraftChange={onDraftChange}
          onDraftBlur={typing.stopTyping}
          onSubmit={() => void onSubmit()}
        />
      </div>

      <p className="read-the-docs">
        Built by Vite <em>inside Docker</em> during <code>cargo build</code>,
        embedded by <code>docker_embed!</code>, and talking Muxio RPC to the
        Rust service in the same binary. Edit{' '}
        <code>embedded-app/frontend/src/</code> and run{' '}
        <code>cargo run</code> (a debug build) to see changes live-reload.
      </p>
    </>
  )
}

export default App
