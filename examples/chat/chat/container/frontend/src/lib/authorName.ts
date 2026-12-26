export const DEFAULT_AUTHOR_NAME = 'anon'

// Usernames are tab-scoped: sessionStorage survives a reload of this
// tab, but other tabs do not share it (unlike localStorage), so each
// tab can keep its own author name.
const AUTHOR_SESSION_STORAGE_KEY = 'muxio-chat-author-session'

export function normalizeAuthorName(value: string): string {
  return value.trim() || DEFAULT_AUTHOR_NAME
}

export function loadStoredAuthorName(): string | null {
  try {
    const stored =
      sessionStorage.getItem(AUTHOR_SESSION_STORAGE_KEY)?.trim() ?? ''
    return stored ? stored : null
  } catch {
    return null
  }
}

export function saveAuthorName(value: string): void {
  try {
    sessionStorage.setItem(AUTHOR_SESSION_STORAGE_KEY, value)
  } catch {
    // Storage may be unavailable; the in-memory name still works for
    // the lifetime of this page load.
  }
}
