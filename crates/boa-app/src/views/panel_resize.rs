//! PanelResizeHandle.tsx: the drag handle on a side panel's inner edge (the
//! sidebar's right edge, the right panel's left edge, the Database Output
//! panel's top edge). The panel follows the pointer while dragging, clamped
//! (sidebar 200–480, right 280–800, bottom 120–min(900, window − 200)), and
//! the size is saved to the prefs once, on release; a double click restores
//! the default.
//!
//! The handle and the drag arithmetic are kit's ([`kit::panel_resize`]);
//! this module adds Boa's panels, limits and prefs. The root view owns the
//! one [`PanelDrag`] in progress and, while there is one, a window-level
//! `MouseMove` / `MouseUp` listener (a `canvas`), so the drag keeps going
//! when the pointer leaves the 6 px handle.

use boa_core::state::prefs::{self as core, Prefs as CorePrefs};
use gpui::{App, Div, Hsla, MouseDownEvent, Pixels, Point, Stateful, Window};
pub use kit::panel_resize::HANDLE;
use kit::panel_resize::{Edge, ResizeDrag};

use crate::models::layout::PanelKind;

impl PanelKind {
    /// The edge its handle sits on.
    pub fn edge(self) -> Edge {
        match self {
            PanelKind::Sidebar => Edge::Right,
            PanelKind::RightPanel => Edge::Left,
            PanelKind::Bottom => Edge::Top,
        }
    }

    /// Whether dragging along x (side panels) or y (the bottom panel).
    pub fn vertical_edge(self) -> bool {
        self.edge().vertical()
    }

    /// Clamps a size in px for a window `window_height` tall.
    pub fn clamp(self, size: f64, window_height: f64) -> u32 {
        match self {
            PanelKind::Sidebar => core::clamp_sidebar_width(size),
            PanelKind::RightPanel => core::clamp_right_panel_width(size),
            PanelKind::Bottom => core::clamp_bottom_height(size, Some(window_height)),
        }
    }

    /// The saved size, clamped (what the panel shows when not dragging).
    pub fn saved_size(self, prefs: &CorePrefs, window_height: f64) -> u32 {
        match self {
            PanelKind::Sidebar => prefs.sidebar_width_px(),
            PanelKind::RightPanel => prefs.right_panel_width_px(),
            PanelKind::Bottom => prefs.bottom_height_px(Some(window_height)),
        }
    }

    /// The default size (double click on the handle).
    pub fn default_size(self) -> u32 {
        let d = CorePrefs::default();
        match self {
            PanelKind::Sidebar => d.sidebar_width,
            PanelKind::RightPanel => d.right_panel_width,
            PanelKind::Bottom => d.bottom_height,
        }
    }

    /// Writes `size` to the pref that holds it.
    pub fn store(self, prefs: &mut CorePrefs, size: u32) {
        match self {
            PanelKind::Sidebar => prefs.sidebar_width = size,
            PanelKind::RightPanel => prefs.right_panel_width = size,
            PanelKind::Bottom => prefs.bottom_height = size,
        }
    }

    /// The handle's accessible label (and tooltip text in the TS).
    pub fn handle_label(self) -> &'static str {
        match self {
            PanelKind::Sidebar => "Resize sidebar",
            PanelKind::RightPanel => "Resize right panel",
            PanelKind::Bottom => "Resize output panel",
        }
    }
}

/// A resize in progress.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PanelDrag {
    pub panel: PanelKind,
    drag: ResizeDrag,
    /// The size now (clamped).
    pub size: u32,
}

impl PanelDrag {
    /// Starts dragging `panel` (now `size` px) from `position`.
    pub fn begin(panel: PanelKind, position: Point<Pixels>, size: u32) -> Self {
        Self {
            panel,
            drag: ResizeDrag::begin(panel.edge(), position, size as f32),
            size,
        }
    }

    /// The pointer moved to `position`: the new clamped size. Dragging away
    /// from the panel grows it.
    pub fn update(&mut self, position: Point<Pixels>, window_height: f32) -> u32 {
        self.size = self.panel.clamp(
            f64::from(self.drag.size_at(position)),
            f64::from(window_height),
        );
        self.size
    }
}

/// The handle for `panel` ([`kit::panel_resize::handle`]): highlights on
/// hover and while `active`. `on_down` gets the press (a double click
/// resets, see the root view).
pub fn handle(
    panel: PanelKind,
    active: bool,
    highlight: Hsla,
    on_down: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let id = match panel {
        PanelKind::Sidebar => "resize-sidebar",
        PanelKind::RightPanel => "resize-right-panel",
        PanelKind::Bottom => "resize-bottom-panel",
    };
    kit::panel_resize::handle(id, panel.edge(), active, highlight, on_down)
}
