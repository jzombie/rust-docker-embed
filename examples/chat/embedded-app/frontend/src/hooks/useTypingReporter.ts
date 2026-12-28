import { useRef, type RefObject } from 'react'
import { sendTyping } from '../rpc'
import { normalizeAuthorName } from '../lib/authorName'

// The sender refreshes their typing notice at this interval while
// composing; receivers keep it live for TYPING_TTL_MS (see
// useChatMessages).
const TYPING_REFRESH_MS = 2000

/**
 * Report this tab's typing state to the Rust service (which relays
 * it to everyone else), throttling refreshes while composing.
 */
export function useTypingReporter(authorRef: RefObject<string>) {
  const typingSentRef = useRef(false)
  const typingLastSentRef = useRef(0)

  const reportTyping = (typing: boolean) => {
    typingSentRef.current = typing
    typingLastSentRef.current = typing ? Date.now() : 0
    void sendTyping(normalizeAuthorName(authorRef.current), typing).catch(
      () => undefined,
    )
  }

  // Announce typing while the draft is non-empty (refreshing
  // periodically), and stop when it clears.
  const noteDraft = (value: string) => {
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

  // Stop announcing typing under the current name, if we were.
  const stopTyping = () => {
    if (typingSentRef.current) reportTyping(false)
  }

  return { noteDraft, stopTyping }
}
