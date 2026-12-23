//! What is behind the chat bar (`ui/chat.rs`): Codex, which answers in the
//! window on the user's ChatGPT plan, and Claude Code, which is opened in a
//! terminal of its own with the question asked.

pub mod chatgpt;
pub mod codex;
pub mod terminal;
