//! Boa's side of the platform hooks. The hooks themselves are kit's
//! ([`kit::platform`]): the wake / network-change watch the reconnect loop
//! listens to (`models::connections`; HANDOFF-PARITY.md §9 Phase 2: "retry
//! on wake and network change"; the Tauri app's late-timer check is kept in
//! [`boa_core::state::reconnect::woke_up`]), and the
//! `applicationShouldTerminate:` hook. [`terminate`] decides, for that hook,
//! whether a Dock quit, logout or restart waits for the open-transaction
//! prompt.

pub mod terminate;
