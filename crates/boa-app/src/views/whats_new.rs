//! The "What's new in Boa X.Y.Z" card ([`WhatsNewView`]) over the main
//! window, showing what [`WhatsNew`] holds: each release's `### New` /
//! `### Fixed` lists (a heading per version when updating skipped some), a
//! "Full release notes" link to the GitHub release, and × / "Got it", which
//! dismiss it and mark the version seen.
//!
//! It is not a dialog: it takes neither the focus nor the keyboard, so a
//! launch after an update can go straight back to work. It sits at the
//! bottom left, above the status bar, clear of the toasts (bottom right),
//! 380 px wide; a long list scrolls.

use boa_core::state::whats_new::{Release, Version};
use gpui::prelude::*;
use gpui::{
    Context, Entity, FontWeight, IntoElement, Render, SharedString, Subscription, Window, div, px,
};
use gpui_component::button::{Button, ButtonVariants as _};

use super::chrome::{IconName, icon_button};
use super::connection_dialog::md_button;
use crate::models::whats_new::WhatsNew;
use crate::theme::{self, ActivePalette as _, Palette};

/// The card's width.
pub const WIDTH: f32 = 380.;
/// Its tallest, when the window leaves room.
pub const MAX_HEIGHT: f32 = 520.;

/// The card's title for the releases it shows (newest first).
pub fn title(releases: &[Release]) -> String {
    match releases.first() {
        Some(newest) => format!("What's new in Boa {}", newest.version),
        None => "What's new in Boa".to_owned(),
    }
}

/// The GitHub release page of `version` ("Full release notes").
pub fn release_notes_url(version: &Version) -> String {
    format!("https://github.com/sharithg1/boa/releases/tag/v{version}")
}

/// The card, empty while [`WhatsNew`] shows nothing.
#[derive(Debug)]
pub struct WhatsNewView {
    model: Entity<WhatsNew>,
    _subscription: Subscription,
}

impl WhatsNewView {
    pub fn new(model: Entity<WhatsNew>, cx: &mut Context<Self>) -> Self {
        let subscription = cx.observe(&model, |_, _, cx| cx.notify());
        Self {
            model,
            _subscription: subscription,
        }
    }

    fn dismiss(&mut self, cx: &mut Context<Self>) {
        self.model.update(cx, |m, cx| m.dismiss(cx));
    }

    fn release_notes(release: &Release, heading: bool, p: &Palette) -> gpui::AnyElement {
        let version_row = heading.then(|| {
            let url = release_notes_url(&release.version);
            div()
                .flex()
                .items_baseline()
                .gap(px(8.))
                .child(
                    div()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(p.body)
                        .child(format!("Boa {}", release.version)),
                )
                .children(release.date.clone().map(|date| {
                    div()
                        .text_size(theme::text::XS)
                        .text_color(p.dim)
                        .child(date)
                }))
                .child(div().flex_1())
                .child(link(
                    SharedString::from(format!("whats-new-notes-{}", release.version)),
                    "Release notes",
                    url,
                    p,
                ))
        });
        let sections = release
            .sections
            .iter()
            .filter(|s| !s.items.is_empty())
            .map(|s| {
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .when(!s.title.is_empty(), |d| {
                        d.child(
                            div()
                                .text_size(theme::text::XS)
                                .line_height(theme::text::XS_LINE)
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(p.quiet)
                                .child(s.title.clone()),
                        )
                    })
                    .children(s.items.iter().map(|item| {
                        div()
                            .flex()
                            .gap(px(7.))
                            .child(div().flex_none().text_color(p.dim).child("•"))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_color(p.soft)
                                    .child(item.clone()),
                            )
                    }))
            });
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .children(version_row)
            .children(sections)
            .into_any_element()
    }
}

/// A text link that opens `url` in the browser.
fn link(
    id: SharedString,
    label: &'static str,
    url: String,
    p: &Palette,
) -> impl IntoElement + use<> {
    let (color, hover) = (p.link, p.body);
    div()
        .id(id)
        .flex_none()
        .cursor_pointer()
        .text_size(theme::text::XS)
        .line_height(theme::text::XS_LINE)
        .text_color(color)
        .hover(move |s| s.text_color(hover).underline())
        .on_click(move |_, _, cx| cx.open_url(&url))
        .child(label)
}

impl Render for WhatsNewView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(releases) = self.model.read(cx).showing().map(<[Release]>::to_vec) else {
            return div().into_any_element();
        };
        let p = cx.palette().clone();
        let viewport = f32::from(window.viewport_size().height);
        // Below the title bar, above the status bar, with some air.
        let max_h = MAX_HEIGHT.min((viewport - 120.).max(160.));
        let several = releases.len() > 1;
        let newest = releases[0].version.clone();

        let header = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .px(px(14.))
            .pt(px(11.))
            .pb(px(8.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(p.body)
                    .child(title(&releases)),
            )
            .child(
                icon_button("whats-new-close", IconName::X, 14., "Close", cx)
                    .debug_selector(|| "whats-new-close".into())
                    .on_click(cx.listener(|this, _, _, cx| this.dismiss(cx))),
            );
        let body = div()
            .id("whats-new-body")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .px(px(14.))
            .pb(px(4.))
            .flex()
            .flex_col()
            .gap(px(14.))
            .children(
                releases
                    .iter()
                    .map(|release| Self::release_notes(release, several, &p)),
            );
        let footer = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .px(px(14.))
            .pt(px(10.))
            .pb(px(12.))
            .border_t_1()
            .border_color(p.border_subtle)
            .child(link(
                "whats-new-full-notes".into(),
                "Full release notes",
                release_notes_url(&newest),
                &p,
            ))
            .child(div().flex_1())
            .child(
                div().debug_selector(|| "whats-new-ok".into()).child(
                    md_button(Button::new("whats-new-ok").primary(), "Got it")
                        .on_click(cx.listener(|this, _, _, cx| this.dismiss(cx))),
                ),
            );

        div()
            .id("whats-new")
            .debug_selector(|| "whats-new".into())
            .absolute()
            .left(px(12.))
            .bottom(px(34.))
            .w(px(WIDTH))
            .max_h(px(max_h))
            .flex()
            .flex_col()
            .gap(px(4.))
            .rounded(theme::radius::LG)
            .border_1()
            .border_color(p.border)
            .bg(p.popover)
            .shadow_lg()
            .text_size(theme::text::SM)
            .line_height(theme::text::SM_LINE)
            .text_color(p.body)
            // Clicks and scrolls stay on the card.
            .occlude()
            .child(header)
            .child(body)
            .child(footer)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn title_and_link_name_the_newest_release() {
        let releases =
            boa_core::state::whats_new::parse("## 0.11.0\n### New\n- a\n## 0.10.0\n### New\n- b\n");
        assert_eq!(title(&releases), "What's new in Boa 0.11.0");
        assert_eq!(
            release_notes_url(&releases[0].version),
            "https://github.com/sharithg1/boa/releases/tag/v0.11.0"
        );
        assert_eq!(title(&[]), "What's new in Boa");
    }
}
