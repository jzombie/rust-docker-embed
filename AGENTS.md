# Writing style

Applies to comments, `CHANGELOG.md`, docs, and commit messages.

## Lead with what it is

- First line: what the thing is, or what the reader gets.
- No background paragraphs, no history, no essay.

## Outcome first, plain words

- Bullet/sentence starts with the outcome: **Live reload no longer drops.**
- Everyday language. Short sentences, one idea per line.
- Jargon only when the reader must act on it (a flag, a command, a
  breaking API name). Otherwise leave internal names out.

Bad: `copy_polling` uses `saturating_sub` on the shared stamp.
Good: **Shutdown cannot hang** when the wake-up connection fails.

## Structure over paragraphs

- Headings, field lists, numbered steps: not wrapped prose.
- Markdown (`CHANGELOG.md`, docs): one line per bullet or paragraph. Do not hard-wrap at 80 chars; let the renderer wrap.
- Comments: headed fields (`Version:` / `Packages:` / `Slot:`) or
  numbered steps, never a paragraph retelling the code.

## How-to instructions

- Give the exact copy-paste command, not a description of it.
- Show what success looks like (example output, what to look for).
- Label alternatives (`Alternative: ...`) instead of burying them.

## Leave out

- Internal plumbing: private functions, CI internals, build
  workarounds, implementation trivia ("X by calling Y which…").
- Mechanism when the outcome is what matters.
- Restating what the code already says.
- Em dashes. Use a colon, commas, parentheses, or a new sentence instead.
