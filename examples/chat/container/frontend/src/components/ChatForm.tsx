import type { RpcStatus } from '../rpc'

const AUTHOR_NAME_MAX_LENGTH = 32
const MESSAGE_TEXT_MAX_LENGTH = 500

export function ChatForm({
  author,
  draft,
  status,
  sending,
  sendError,
  onAuthorChange,
  onDraftChange,
  onDraftBlur,
  onSubmit,
}: {
  author: string
  draft: string
  status: RpcStatus
  sending: boolean
  sendError: string | null
  onAuthorChange: (value: string) => void
  onDraftChange: (value: string) => void
  onDraftBlur: () => void
  onSubmit: () => void
}) {
  return (
    <>
      <form
        className="chat-form"
        onSubmit={(event) => {
          event.preventDefault()
          onSubmit()
        }}
      >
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
          onBlur={onDraftBlur}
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
    </>
  )
}
