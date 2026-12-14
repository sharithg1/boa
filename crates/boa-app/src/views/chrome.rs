//! Boa's chrome: kit's shared pieces ([`kit::chrome`]: icons, the ghost icon
//! button, menu rows, status dots, keycaps, window dragging), re-exported so
//! views use `chrome::…` for all of them, plus Boa's icon list and logos.

use boa_core::connections::DbKind;
use gpui::prelude::*;
use gpui::px;
use gpui_component::Icon;
pub use kit::chrome::*;

/// Every icon the views use (checked by a test: each must load from
/// [`crate::assets::Assets`]; gpui-component bundles only a default set, the
/// others are copied into `assets/icons/`). Add new ones here.
pub const USED_ICONS: &[IconName] = &[
    IconName::ArrowDown,
    IconName::ArrowLeft,
    IconName::ArrowRight,
    IconName::ArrowUp,
    IconName::Boxes,
    IconName::Braces,
    IconName::Check,
    IconName::ChevronDown,
    IconName::ChevronLeft,
    IconName::ChevronRight,
    IconName::ChevronsLeft,
    IconName::CircleAlert,
    IconName::Copy,
    IconName::ChevronsDownUp,
    IconName::CircleAlert,
    IconName::CircleCheck,
    IconName::Columns3,
    IconName::Copy,
    IconName::CornerDownLeft,
    IconName::Cylinder,
    IconName::Database,
    IconName::Download,
    IconName::Ellipsis,
    IconName::Eye,
    IconName::FileCode,
    IconName::FileDown,
    IconName::Folder,
    IconName::Hash,
    IconName::Info,
    IconName::KeyRound,
    IconName::Keyboard,
    IconName::Layers,
    IconName::Link2,
    IconName::ListOrdered,
    IconName::ListTree,
    IconName::Lock,
    IconName::Minus,
    IconName::Palette,
    IconName::PanelBottom,
    IconName::PanelLeft,
    IconName::PanelRight,
    IconName::Pencil,
    IconName::Play,
    IconName::Plug,
    IconName::Plus,
    IconName::Puzzle,
    IconName::RefreshCw,
    IconName::ScrollText,
    IconName::Search,
    IconName::Server,
    IconName::Settings,
    IconName::Shapes,
    IconName::Square,
    IconName::SquareCheck,
    IconName::SquareFunction,
    IconName::SquareTerminal,
    IconName::Table2,
    IconName::Tag,
    IconName::TextAlignStart,
    IconName::TextInitial,
    IconName::Trash,
    IconName::TriangleAlert,
    IconName::Type,
    IconName::Undo2,
    IconName::Unplug,
    IconName::Workflow,
    IconName::X,
    IconName::Zap,
];

/// Lucide icons gpui-component doesn't bundle (`assets/icons/`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BoaIcon {
    /// Lucide `history` (query history).
    History,
    /// Lucide `undo-2` (revert all changes).
    Undo2,
    /// The PostgreSQL elephant (Simple Icons, CC0): PostgreSQL connections.
    Postgres,
    /// The Redis logo (Simple Icons, CC0): Redis connections.
    Redis,
    /// The Snowflake logo (Simple Icons, CC0): Snowflake connections.
    Snowflake,
}

impl BoaIcon {
    pub const ALL: &[BoaIcon] = &[
        BoaIcon::History,
        BoaIcon::Undo2,
        BoaIcon::Postgres,
        BoaIcon::Redis,
        BoaIcon::Snowflake,
    ];

    /// The SVG's asset path.
    pub fn path(self) -> &'static str {
        match self {
            BoaIcon::History => "icons/history.svg",
            BoaIcon::Undo2 => "icons/undo-2.svg",
            BoaIcon::Postgres => "icons/postgresql.svg",
            BoaIcon::Redis => "icons/redis.svg",
            BoaIcon::Snowflake => "icons/snowflake.svg",
        }
    }

    pub fn icon(self) -> Icon {
        Icon::default().path(self.path())
    }
}

/// A database kind's logo (the PostgreSQL elephant, the Redis cube, the
/// Snowflake flake), `size`
/// px square, in its brand colour: what identifies a connection's type, as
/// in DataGrip's Database Explorer.
pub fn db_logo(kind: DbKind, size: f32) -> Icon {
    let (logo, rgb) = match kind {
        // PostgreSQL's #336791, lightened so it reads on the dark sidebar too.
        DbKind::Postgres => (BoaIcon::Postgres, 0x4f8fcf),
        DbKind::Redis => (BoaIcon::Redis, 0xdc382d),
        DbKind::Snowflake => (BoaIcon::Snowflake, 0x29b5e8),
    };
    logo.icon().size(px(size)).text_color(gpui::rgb(rgb))
}
