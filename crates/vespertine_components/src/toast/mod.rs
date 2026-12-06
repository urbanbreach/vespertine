//! Paused timed toast stacks with swipe dismissal (CMP-018).
//!
//! Any code with application access publishes notices ([`show`], [`show_copyable`], [`error`],
//! [`success`], [`info`]); every window mounts one host with [`render_toaster`] at the root of its
//! element tree. Countdown pauses while the stack is hovered, has focus, or the window is
//! inactive. The collapsed stack shows at most three cards; hovering or focusing it fans it out.
//! New cards rise and fade in, removed cards fade out, and a rightward swipe dismisses a card.
//! The pure model ([`model`]) carries every rule with an explicit clock.

pub mod host;
pub mod model;

pub use host::{
    error, info, live_messages, render_toaster, scheduled_wakeup, show, show_copyable, success,
    take_error, update_queue, with_queue,
};
pub use model::{ToastCopy, ToastKind, ToastQueue, WakePlan};
