//! Keep Mac Awake: while on, the Mac doesn't idle-sleep (like `caffeinate`),
//! so long queries, exports and SSH tunnels keep running when the user
//! steps away. The display may still sleep and the screen lock. Toggled from
//! the status bar's cup, Boa → Keep Mac Awake and the command palette; off
//! at every launch (not saved), and macOS drops it when Boa quits.

use gpui::Context;
use kit::platform::KeepAwake as Assertion;

/// What `pmset -g assertions` shows for Boa while on.
pub const REASON: &str = "Boa: Keep Mac Awake is on";

/// Whether Boa keeps the Mac awake.
#[derive(Debug, Default)]
pub struct KeepAwake {
    /// The power assertion, held while on.
    assertion: Option<Assertion>,
}

impl KeepAwake {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_on(&self) -> bool {
        self.assertion.is_some()
    }

    /// Turns it on or off (nothing if already so).
    pub fn set(&mut self, on: bool, cx: &mut Context<Self>) {
        if on == self.is_on() {
            return;
        }
        self.assertion = on.then(|| Assertion::begin(REASON, false));
        cx.notify();
    }

    pub fn toggle(&mut self, cx: &mut Context<Self>) {
        self.set(!self.is_on(), cx);
    }
}

#[cfg(test)]
mod tests {
    use gpui::{AppContext as _, TestAppContext};

    use super::*;

    #[gpui::test]
    fn toggles_and_notifies(cx: &mut TestAppContext) {
        let model = cx.new(|_| KeepAwake::new());
        let notified = std::rc::Rc::new(std::cell::Cell::new(0));
        let count = notified.clone();
        cx.update(|cx| {
            cx.observe(&model, move |_, _| count.set(count.get() + 1))
                .detach()
        });
        assert!(!model.read_with(cx, |m, _| m.is_on()));
        model.update(cx, |m, cx| m.toggle(cx));
        assert!(model.read_with(cx, |m, _| m.is_on()));
        model.update(cx, |m, cx| m.set(true, cx));
        model.update(cx, |m, cx| m.toggle(cx));
        assert!(!model.read_with(cx, |m, _| m.is_on()));
        assert_eq!(notified.get(), 2, "set to the same state doesn't notify");
    }
}
