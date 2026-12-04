//! Quits that don't go through Boa's menu or ⌘Q: **Dock → Quit, logging
//! out, restarting or shutting down** (P0-2 in docs/parity-audit.md).
//!
//! All of them reach AppKit's `-[NSApplication terminate:]`, which asks the
//! app delegate's `applicationShouldTerminate:`. GPUI 0.3.14's delegate
//! (`GPUIApplicationDelegate`) doesn't implement it, so those quits went
//! straight to `applicationWillTerminate:` and the server rolled open
//! transactions back silently. The Tauri app held them through
//! `RunEvent::ExitRequested` (src `crates/boa-desktop/src/lib.rs:345-360`).
//!
//! kit's [`kit::platform::terminate::intercept`] adds
//! `applicationShouldTerminate:` to GPUI's delegate class at run time. The
//! method asks a handler the app installs ([`crate::app::terminate_handler`]), which decides with
//! [`decide`] from a [`QuitGuard`] (plain `Cell`s, so the hook never borrows
//! GPUI's `App`):
//!
//! - the app is already quitting (asked and answered, ⌘Q with nothing open,
//!   …), or no transaction is open: [`TerminateReply::Now`], the quit goes on
//!   with every `on_app_quit` hook (session flush, export cleanup, tunnels);
//! - a transaction is open and the user wasn't asked in the last 3 s
//!   ([`QuitGate`], shared with ⌘Q): [`TerminateReply::Cancel`], and the app
//!   shows the usual "Quit with an open transaction?" prompt; confirming rolls
//!   back and quits through the normal path (now `quitting`, so let through);
//! - asked within the last 3 s: [`TerminateReply::Now`] (a stuck UI can't
//!   keep the app open), as in Tauri.
//!
//! Cancelling a logout or restart makes macOS say "Boa cancelled logout",
//! as the Tauri app (tao answers `NSTerminateCancel` for a held exit).
//!
//! The hook and its `unsafe` are kit's; this module is only Boa's policy.

use std::cell::Cell;

use boa_core::state::guards::{QuitDecision, QuitGate};
use kit::platform::terminate::TerminateReply;

/// Whether a terminate request goes through: `quitting` (the app already
/// decided to quit), `open_tx` (some session has a transaction open), and
/// the ⌘Q gate (asked within 3 s: through). The gate is only consulted, and
/// restarted, when there is something to ask about.
pub fn decide(quitting: bool, open_tx: bool, gate: &mut QuitGate, now_ms: u64) -> TerminateReply {
    if quitting || !open_tx {
        return TerminateReply::Now;
    }
    match gate.request(now_ms) {
        QuitDecision::Quit => TerminateReply::Now,
        QuitDecision::Ask => TerminateReply::Cancel,
    }
}

/// What decides a quit, readable without GPUI's `App` (AppKit calls the hook
/// on the main thread, between GPUI's updates; the app keeps this current).
#[derive(Debug, Default)]
pub struct QuitGuard {
    gate: Cell<QuitGate>,
    quitting: Cell<bool>,
    open_tx: Cell<bool>,
}

impl QuitGuard {
    /// A quit request at `now_ms` through the 3 s gate (⌘Q, the menu).
    pub fn request(&self, now_ms: u64) -> QuitDecision {
        let mut gate = self.gate.get();
        let decision = gate.request(now_ms);
        self.gate.set(gate);
        decision
    }

    /// A terminate request from AppKit at `now_ms` ([`decide`]).
    pub fn should_terminate(&self, now_ms: u64) -> TerminateReply {
        let mut gate = self.gate.get();
        let reply = decide(self.quitting.get(), self.open_tx.get(), &mut gate, now_ms);
        self.gate.set(gate);
        reply
    }

    /// The app is on its way out: let every terminate through.
    pub fn set_quitting(&self) {
        self.quitting.set(true);
    }

    pub fn is_quitting(&self) -> bool {
        self.quitting.get()
    }

    /// Whether a transaction is open (mirrored from the Transactions model).
    pub fn set_open_tx(&self, open: bool) {
        self.open_tx.set(open);
    }

    pub fn open_tx(&self) -> bool {
        self.open_tx.get()
    }
}

#[cfg(test)]
mod tests {
    use boa_core::state::guards::QUIT_AGAIN_MS;

    use super::*;

    const T: u64 = 1_700_000_000_000;

    #[test]
    fn nothing_open_quits_now_without_touching_the_gate() {
        let mut gate = QuitGate::default();
        assert_eq!(decide(false, false, &mut gate, T), TerminateReply::Now);
        assert_eq!(gate, QuitGate::default());
        // So a ⌘Q right after still asks.
        assert_eq!(gate.request(T + 1), QuitDecision::Ask);
    }

    #[test]
    fn an_open_transaction_cancels_and_asks_then_a_second_quit_within_3_s_goes_through() {
        let mut gate = QuitGate::default();
        assert_eq!(decide(false, true, &mut gate, T), TerminateReply::Cancel);
        assert_eq!(
            decide(false, true, &mut gate, T + QUIT_AGAIN_MS),
            TerminateReply::Now
        );
        // Long after: asks again.
        assert_eq!(
            decide(false, true, &mut gate, T + 3 * QUIT_AGAIN_MS),
            TerminateReply::Cancel
        );
    }

    #[test]
    fn once_quitting_every_terminate_goes_through() {
        let mut gate = QuitGate::default();
        assert_eq!(decide(true, true, &mut gate, T), TerminateReply::Now);
        assert_eq!(decide(true, true, &mut gate, T + 1), TerminateReply::Now);
        assert_eq!(gate, QuitGate::default(), "not counted as asking");
    }

    #[test]
    fn the_guard_shares_the_gate_between_cmd_q_and_the_dock() {
        let guard = QuitGuard::default();
        guard.set_open_tx(true);
        // ⌘Q asked; the Dock's quit 1 s later goes through.
        assert_eq!(guard.request(T), QuitDecision::Ask);
        assert_eq!(guard.should_terminate(T + 1_000), TerminateReply::Now);
        // The Dock asked; ⌘Q 1 s later quits anyway.
        assert_eq!(guard.should_terminate(T + 10_000), TerminateReply::Cancel);
        assert_eq!(guard.request(T + 11_000), QuitDecision::Quit);
        // Confirmed (quitting): the quit's own terminate isn't held.
        guard.set_quitting();
        assert!(guard.is_quitting());
        assert_eq!(guard.should_terminate(T + 11_001), TerminateReply::Now);
        // Closed transactions: through.
        let guard = QuitGuard::default();
        assert_eq!(guard.should_terminate(T), TerminateReply::Now);
    }
}
