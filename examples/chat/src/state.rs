use std::collections::VecDeque;
use std::sync::{Mutex, OnceLock};

use docker_embed_chat_example_service_definition::ChatMessage;
use docker_embed_extras::chrono;

const MAX_STORED_MESSAGES: usize = 100;

/// Chat history for the whole process, shared by every connected
/// frontend (each WebSocket gets its own sync server/endpoint,
/// but all handlers operate on this one history).
pub struct ChatState {
    inner: Mutex<ChatStateInner>,
}

struct ChatStateInner {
    messages: VecDeque<ChatMessage>,
    next_seq: u32,
}

impl ChatState {
    pub fn new() -> Self {
        ChatState {
            inner: Mutex::new(ChatStateInner {
                messages: VecDeque::new(),
                next_seq: 1,
            }),
        }
    }

    /// Stamp and store one message, returning the stored copy.
    /// The stamp is the instant *and* the server's UTC offset, so
    /// clients can all render the same server-local wall-clock
    /// time instead of each converting into its own timezone.
    pub fn append(&self, author: String, text: String) -> ChatMessage {
        let mut inner = self.lock();
        let seq = inner.next_seq;
        inner.next_seq = inner.next_seq.wrapping_add(1);
        let now = chrono::Local::now();
        let message = ChatMessage {
            seq,
            author,
            text,
            sent_at_ms: now.timestamp_millis(),
            server_utc_offset_minutes: now.offset().local_minus_utc() / 60,
        };
        inner.messages.push_back(message.clone());
        while inner.messages.len() > MAX_STORED_MESSAGES {
            inner.messages.pop_front();
        }
        message
    }

    /// The most recent `limit` messages, oldest first.
    pub fn recent(&self, limit: u32) -> Vec<ChatMessage> {
        let inner = self.lock();
        let skip = inner.messages.len().saturating_sub(limit as usize);
        inner.messages.iter().skip(skip).cloned().collect()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, ChatStateInner> {
        self.inner
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }
}

impl Default for ChatState {
    fn default() -> Self {
        Self::new()
    }
}

/// The one process-wide chat state every `/rpc` handler shares.
pub fn shared() -> &'static ChatState {
    static STATE: OnceLock<ChatState> = OnceLock::new();
    STATE.get_or_init(ChatState::new)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn append_assigns_sequence_numbers_and_recent_limits() {
        let state = ChatState::new();
        let first = state.append("ada".to_string(), "hello".to_string());
        let second = state.append("bo".to_string(), "hi".to_string());

        assert_eq!(first.seq, 1);
        assert_eq!(second.seq, 2);
        assert_ne!(first.sent_at_ms, 0);
        assert_eq!(state.recent(10), vec![first.clone(), second.clone()]);
        assert_eq!(state.recent(1), vec![second]);
    }

    #[test]
    fn history_is_capped() {
        let state = ChatState::new();
        for n in 0..(MAX_STORED_MESSAGES + 1) {
            state.append("ada".to_string(), format!("message {n}"));
        }

        let recent = state.recent(u32::MAX);
        assert_eq!(recent.len(), MAX_STORED_MESSAGES);
        assert_eq!(recent.first().expect("oldest").seq, 2);
    }
}
