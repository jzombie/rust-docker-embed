export function TypingIndicator({
  typingUsers,
}: {
  typingUsers: Record<string, number>
}) {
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
    <p className="typing-indicator" aria-live="polite">
      {typingLabel}
    </p>
  )
}
