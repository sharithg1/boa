//! In-app toasts: the [`Toasts`] model (store.ts `pushToast` /
//! `dismissToast` of the Tauri apps) and [`ToastsView`], its overlay
//! (Toasts.tsx): stacked at the bottom right (16 px from the right edge, 34 px
//! from the bottom, just above a status bar; 8 px apart, newest nearest the
//! corner, at most 400 px wide). A card: status dot (success / error), title
//! (medium for success / error), body (up to 3 lines), optional action
//! button, and a × that shows on hover (success / error).
//!
//! - A toast shows for its TTL ([`DEFAULT_TTL`], 6 s; `None`: until dismissed).
//! - One pushed with the `key` of a toast still showing replaces it in place,
//!   keeping its id (and position), and restarts its TTL: one status toast per
//!   connection, not one per retry round (in Boa).
//! - At most [`MAX_TOASTS`] show; pushing a sixth drops the oldest.
//! - Kinds: info (no dot, plain title), success (green dot), error (red dot).
//!   An optional action button runs a callback and dismisses the toast.

use std::collections::HashMap;
use std::fmt;
use std::rc::Rc;
use std::time::Duration;

use gpui::prelude::*;
use gpui::{App, Context, Entity, FontWeight, SharedString, Subscription, Task, Window, div, px};

use crate::chrome::{DotKind, IconName, status_dot};
use crate::theme::{self, ActivePalette as _};

/// How long a toast shows by default (pushToast's `ttlMs = 6000`).
pub const DEFAULT_TTL: Duration = Duration::from_millis(6000);

/// At most this many toasts show (`.slice(-5)`).
pub const MAX_TOASTS: usize = 5;

/// Identifies a toast; a keyed replacement keeps the id.
pub type ToastId = u64;

/// store.ts `Toast['kind']`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ToastKind {
    Info,
    Success,
    Error,
}

/// What a toast's button runs.
pub type ToastCallback = Rc<dyn Fn(&mut Window, &mut App)>;

/// A button on a toast (`action: { label, run }`).
#[derive(Clone)]
pub struct ToastAction {
    pub label: SharedString,
    pub run: ToastCallback,
}

impl fmt::Debug for ToastAction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ToastAction")
            .field("label", &self.label)
            .finish_non_exhaustive()
    }
}

/// A toast showing.
#[derive(Debug, Clone)]
pub struct Toast {
    pub id: ToastId,
    /// A toast pushed with the key of one still showing replaces it.
    pub key: Option<SharedString>,
    pub kind: ToastKind,
    pub title: SharedString,
    pub body: Option<SharedString>,
    pub action: Option<ToastAction>,
}

/// What to show (`Omit<Toast, 'id'>`), built with [`NewToast::info`] etc.
#[derive(Debug, Clone)]
pub struct NewToast {
    pub key: Option<SharedString>,
    pub kind: ToastKind,
    pub title: SharedString,
    pub body: Option<SharedString>,
    pub action: Option<ToastAction>,
}

impl NewToast {
    pub fn new(kind: ToastKind, title: impl Into<SharedString>) -> Self {
        Self {
            key: None,
            kind,
            title: title.into(),
            body: None,
            action: None,
        }
    }

    pub fn info(title: impl Into<SharedString>) -> Self {
        Self::new(ToastKind::Info, title)
    }

    pub fn success(title: impl Into<SharedString>) -> Self {
        Self::new(ToastKind::Success, title)
    }

    pub fn error(title: impl Into<SharedString>) -> Self {
        Self::new(ToastKind::Error, title)
    }

    /// Replaces a toast with the same key that is still showing.
    pub fn key(mut self, key: impl Into<SharedString>) -> Self {
        self.key = Some(key.into());
        self
    }

    pub fn body(mut self, body: impl Into<SharedString>) -> Self {
        self.body = Some(body.into());
        self
    }

    /// A button that runs `run` and dismisses the toast.
    pub fn action(
        mut self,
        label: impl Into<SharedString>,
        run: impl Fn(&mut Window, &mut App) + 'static,
    ) -> Self {
        self.action = Some(ToastAction {
            label: label.into(),
            run: Rc::new(run),
        });
        self
    }
}

/// The toasts entity.
#[derive(Default)]
pub struct Toasts {
    toasts: Vec<Toast>,
    next_id: ToastId,
    timers: HashMap<ToastId, Task<()>>,
}

impl fmt::Debug for Toasts {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Toasts")
            .field("toasts", &self.toasts)
            .finish_non_exhaustive()
    }
}

impl Toasts {
    pub fn new() -> Self {
        Self::default()
    }

    /// The toasts showing, oldest first.
    pub fn toasts(&self) -> &[Toast] {
        &self.toasts
    }

    /// Shows `toast` for [`DEFAULT_TTL`]. Returns its id.
    pub fn push(&mut self, toast: NewToast, cx: &mut Context<Self>) -> ToastId {
        self.push_for(toast, Some(DEFAULT_TTL), cx)
    }

    /// Shows `toast` for `ttl` (None: until dismissed). A toast with the same
    /// key still showing is replaced in place and keeps its id.
    pub fn push_for(
        &mut self,
        toast: NewToast,
        ttl: Option<Duration>,
        cx: &mut Context<Self>,
    ) -> ToastId {
        let same = toast
            .key
            .as_ref()
            .and_then(|key| self.toasts.iter().position(|t| t.key.as_ref() == Some(key)));
        let id = match same {
            Some(i) => self.toasts[i].id,
            None => {
                self.next_id += 1;
                self.next_id
            }
        };
        self.timers.remove(&id);
        let shown = Toast {
            id,
            key: toast.key,
            kind: toast.kind,
            title: toast.title,
            body: toast.body,
            action: toast.action,
        };
        match same {
            Some(i) => self.toasts[i] = shown,
            None => {
                self.toasts.push(shown);
                while self.toasts.len() > MAX_TOASTS {
                    let dropped = self.toasts.remove(0);
                    self.timers.remove(&dropped.id);
                }
            }
        }
        if let Some(ttl) = ttl.filter(|ttl| !ttl.is_zero()) {
            let timer = cx.spawn(async move |this, cx| {
                cx.background_executor().timer(ttl).await;
                this.update(cx, |this, cx| this.dismiss(id, cx)).ok();
            });
            self.timers.insert(id, timer);
        }
        cx.notify();
        id
    }

    /// Removes a toast (its × or action button, or its TTL).
    pub fn dismiss(&mut self, id: ToastId, cx: &mut Context<Self>) {
        self.timers.remove(&id);
        let before = self.toasts.len();
        self.toasts.retain(|t| t.id != id);
        if self.toasts.len() != before {
            cx.notify();
        }
    }

    /// Removes the toast with `key`, if one shows (e.g. a connection's failure
    /// toast once it is back).
    pub fn dismiss_key(&mut self, key: &str, cx: &mut Context<Self>) {
        if let Some(id) = self.find_key(key).map(|t| t.id) {
            self.dismiss(id, cx);
        }
    }

    /// The toast with `key`, if one shows.
    pub fn find_key(&self, key: &str) -> Option<&Toast> {
        self.toasts.iter().find(|t| t.key.as_deref() == Some(key))
    }

    /// store.ts `reportError(title, err)`: an error toast with the message.
    pub fn report_error(
        &mut self,
        title: impl Into<SharedString>,
        message: impl Into<SharedString>,
        cx: &mut Context<Self>,
    ) -> ToastId {
        self.push(NewToast::error(title).body(message), cx)
    }
}

/// The toasts overlay.
#[derive(Debug)]
pub struct ToastsView {
    toasts: Entity<Toasts>,
    _subscription: Subscription,
}

impl ToastsView {
    pub fn new(toasts: Entity<Toasts>, cx: &mut Context<Self>) -> Self {
        let subscription = cx.observe(&toasts, |_, _, cx| cx.notify());
        Self {
            toasts,
            _subscription: subscription,
        }
    }
}

impl Render for ToastsView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.palette().clone();
        let toasts = self.toasts.read(cx).toasts().to_vec();
        let model = self.toasts.clone();
        let cards = toasts.into_iter().map(|t| {
            let id = t.id;
            let group: SharedString = format!("toast-{id}").into();
            let plain = t.kind == ToastKind::Info;
            let dot = match t.kind {
                ToastKind::Error => Some(DotKind::Err),
                ToastKind::Success => Some(DotKind::Ok),
                ToastKind::Info => None,
            };
            let action = t.action.clone().map(|action| {
                let model = model.clone();
                div()
                    .id(("toast-action", id))
                    .flex_none()
                    .my(px(-2.))
                    .px(px(6.))
                    .py(px(2.))
                    .rounded(px(4.))
                    .cursor_pointer()
                    .text_size(theme::text::SM)
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(p.body)
                    .hover(|s| s.bg(p.hover_strong))
                    .on_click(move |_, window, cx| {
                        (action.run)(window, cx);
                        model.update(cx, |m, cx| m.dismiss(id, cx));
                    })
                    .child(action.label.clone())
            });
            let dismiss = (!plain).then(|| {
                let model = model.clone();
                div()
                    .id(("toast-dismiss", id))
                    .flex_none()
                    .mr(px(-4.))
                    .size(px(16.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(3.))
                    .cursor_pointer()
                    .text_color(p.dim)
                    .opacity(0.)
                    .group_hover(group.clone(), |s| s.opacity(1.))
                    .hover(|s| s.text_color(p.body))
                    .on_click(move |_, _, cx| model.update(cx, |m, cx| m.dismiss(id, cx)))
                    .child(gpui_component::Icon::new(IconName::X).size(px(14.)))
            });
            div()
                .id(("toast", id))
                .group(group.clone())
                .flex()
                .items_start()
                .gap(px(10.))
                .max_w(px(400.))
                .rounded(theme::radius::LG)
                .border_1()
                .border_color(p.border)
                .bg(p.muted)
                .px(px(13.))
                .py(px(9.))
                .text_size(theme::text::SM)
                .text_color(p.body)
                .shadow_lg()
                .children(dot.map(|kind| div().mt(px(6.)).child(status_dot(kind, 7., cx))))
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .child(
                            div()
                                .when(!plain, |d| d.font_weight(FontWeight::MEDIUM))
                                .child(t.title.clone()),
                        )
                        .children(t.body.clone().map(|body| {
                            div()
                                .mt(px(2.))
                                .text_size(theme::text::XS)
                                .line_height(theme::text::XS_LINE)
                                .text_color(p.quiet)
                                .line_clamp(3)
                                .child(body)
                        })),
                )
                .children(action)
                .children(dismiss)
        });
        div()
            .absolute()
            .right(px(16.))
            .bottom(px(34.))
            .flex()
            .flex_col()
            .items_end()
            .gap(px(8.))
            .children(cards)
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use gpui::TestAppContext;

    use super::*;

    #[gpui::test]
    fn a_toast_with_the_same_key_replaces_the_one_showing(cx: &mut TestAppContext) {
        let toasts = cx.new(|_| Toasts::new());
        let (a, b, a2) = toasts.update(cx, |t, cx| {
            let a = t.push(NewToast::error("Connection lost").key("conn:1"), cx);
            let b = t.push(NewToast::info("Copied"), cx);
            let a2 = t.push(NewToast::success("Reconnected to Local").key("conn:1"), cx);
            (a, b, a2)
        });
        assert_eq!(a, a2, "keeps its id");
        assert_ne!(a, b);
        toasts.read_with(cx, |t, _| {
            assert_eq!(t.toasts().len(), 2);
            assert_eq!(t.toasts()[0].title.as_ref(), "Reconnected to Local");
            assert_eq!(t.toasts()[1].title.as_ref(), "Copied");
        });
        // The replacement restarted the TTL: both go after 6 s.
        cx.executor().advance_clock(Duration::from_millis(5_900));
        cx.run_until_parked();
        toasts.read_with(cx, |t, _| assert_eq!(t.toasts().len(), 2));
        cx.executor().advance_clock(Duration::from_millis(200));
        cx.run_until_parked();
        toasts.read_with(cx, |t, _| assert!(t.toasts().is_empty()));

        // At most five; the oldest goes. A toast without TTL stays.
        toasts.update(cx, |t, cx| {
            for i in 0..7 {
                t.push_for(NewToast::info(format!("t{i}")), None, cx);
            }
        });
        toasts.read_with(cx, |t, _| {
            assert_eq!(t.toasts().len(), MAX_TOASTS);
            assert_eq!(t.toasts()[0].title.as_ref(), "t2");
        });
        cx.executor().advance_clock(Duration::from_secs(60));
        cx.run_until_parked();
        toasts.read_with(cx, |t, _| assert_eq!(t.toasts().len(), MAX_TOASTS));
        // Dismissing by key.
        toasts.update(cx, |t, cx| {
            t.push(NewToast::error("x").key("k"), cx);
            t.dismiss_key("k", cx);
            assert!(t.find_key("k").is_none());
        });
    }
}
