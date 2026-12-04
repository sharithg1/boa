//! PanelResizeHandle.tsx's mechanics: the drag handle on a side panel's inner
//! edge and the size arithmetic while dragging. The app decides the limits
//! (clamping), when to save, and what a double click resets to.
//!
//! The view that owns a drag in progress should also listen for `MouseMove` /
//! `MouseUp` at the window level (a `canvas`) while there is one, so the drag
//! keeps going when the pointer leaves the 6 px handle.

use gpui::prelude::*;
use gpui::{
    App, Div, ElementId, Hsla, MouseButton, MouseDownEvent, Pixels, Point, Stateful, Window, div,
    px,
};

/// Thickness of the handle (`w-1.5` / `h-1.5`), centred on the panel edge.
pub const HANDLE: Pixels = px(6.);

/// The panel edge a handle sits on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Edge {
    /// A panel on the window's left (a sidebar): its right edge.
    Right,
    /// A panel on the window's right: its left edge.
    Left,
    /// A panel along the bottom: its top edge.
    Top,
}

impl Edge {
    /// Whether the edge is vertical (dragging along x) rather than horizontal
    /// (along y).
    pub fn vertical(self) -> bool {
        !matches!(self, Edge::Top)
    }

    /// The pointer coordinate that moves this edge.
    fn coordinate(self, position: Point<Pixels>) -> f32 {
        f32::from(if self.vertical() {
            position.x
        } else {
            position.y
        })
    }

    /// +1 when moving the pointer towards larger coordinates grows the panel.
    fn grows_with(self) -> f32 {
        match self {
            Edge::Right => 1.,
            Edge::Left | Edge::Top => -1.,
        }
    }
}

/// A resize in progress: where it started and the panel's size then.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ResizeDrag {
    edge: Edge,
    /// Pointer coordinate (x or y) at the press.
    start: f32,
    /// Panel size at the press.
    start_size: f32,
}

impl ResizeDrag {
    /// Starts dragging `edge` of a panel `size` px big from `position`.
    pub fn begin(edge: Edge, position: Point<Pixels>, size: f32) -> Self {
        Self {
            edge,
            start: edge.coordinate(position),
            start_size: size,
        }
    }

    pub fn edge(&self) -> Edge {
        self.edge
    }

    /// The panel's size with the pointer at `position`, not clamped.
    /// Dragging away from the panel grows it.
    pub fn size_at(&self, position: Point<Pixels>) -> f32 {
        self.start_size + (self.edge.coordinate(position) - self.start) * self.edge.grows_with()
    }
}

/// A handle on `edge`: a 6 px strip (absolutely positioned by the caller)
/// that highlights on hover and while `active`. `on_down` gets the press
/// (the propagation is stopped and the default prevented first).
pub fn handle(
    id: impl Into<ElementId>,
    edge: Edge,
    active: bool,
    highlight: Hsla,
    on_down: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let el = div()
        .id(id)
        .absolute()
        .hover(move |s| s.bg(highlight))
        .when(active, |d| d.bg(highlight))
        .on_mouse_down(MouseButton::Left, move |event, window, cx| {
            cx.stop_propagation();
            window.prevent_default();
            on_down(event, window, cx);
        });
    if edge.vertical() {
        el.w(HANDLE).cursor_col_resize()
    } else {
        el.h(HANDLE).cursor_row_resize()
    }
}

#[cfg(test)]
mod tests {
    use gpui::point;

    use super::*;

    #[test]
    fn dragging_away_from_the_panel_grows_it() {
        // A left sidebar 300 px wide: its right edge, dragged right.
        let d = ResizeDrag::begin(Edge::Right, point(px(300.), px(50.)), 300.);
        assert_eq!(d.size_at(point(px(340.), px(0.))), 340.);
        // A right panel: its left edge, dragged left.
        let d = ResizeDrag::begin(Edge::Left, point(px(900.), px(50.)), 320.);
        assert_eq!(d.size_at(point(px(880.), px(50.))), 340.);
        // A bottom panel: its top edge, dragged up; x doesn't matter.
        let d = ResizeDrag::begin(Edge::Top, point(px(10.), px(500.)), 200.);
        assert_eq!(d.size_at(point(px(999.), px(450.))), 250.);
        assert!(Edge::Right.vertical() && Edge::Left.vertical() && !Edge::Top.vertical());
    }
}
