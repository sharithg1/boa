//! Revealing a catalog object in the explorer (a console's Go to
//! Declaration): its ancestors expand, its row is scrolled to and focused,
//! and a table (or a column's table) opens as a preview tab, as a click on
//! its row does.

use boa_core::model::TableKind;
use boa_core::sql::Target;
use gpui::Context;

use super::Sidebar;
use crate::app_state::AppState;
use crate::models::catalogs::DbKey;

/// The rows of a reveal: the ids to expand (outermost first) and the row to
/// focus (the deepest one; a hidden views group leaves its parents).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RevealPath {
    pub expand: Vec<String>,
    /// The rows to focus, deepest first (the first one shown wins).
    pub focus: Vec<String>,
}

/// The tree ids of `target` in `key`'s database (see `tree::build`). None
/// for a target in the text (an alias, a CTE).
pub fn reveal_path(key: &DbKey, target: &Target) -> Option<RevealPath> {
    let cid = key.connection_id.as_str();
    let did = format!("{cid}/{}", key.database);
    let sid = |schema: &str| format!("{did}/{schema}");
    let gid = |schema: &str, kind: TableKind| format!("{}/#{}", sid(schema), kind.as_str());
    let tid = |schema: &str, kind: TableKind, table: &str| format!("{}/{table}", gid(schema, kind));
    let path = match target {
        Target::Schema { schema } => RevealPath {
            expand: vec![cid.to_owned(), did.clone()],
            focus: vec![sid(schema), did.clone()],
        },
        Target::Table {
            schema,
            table,
            kind,
        } => RevealPath {
            expand: vec![cid.to_owned(), did.clone(), sid(schema), gid(schema, *kind)],
            focus: vec![tid(schema, *kind, table), sid(schema), did.clone()],
        },
        Target::Column {
            schema,
            table,
            kind,
            column,
        } => {
            let t = tid(schema, *kind, table);
            RevealPath {
                expand: vec![
                    cid.to_owned(),
                    did.clone(),
                    sid(schema),
                    gid(schema, *kind),
                    t.clone(),
                ],
                focus: vec![format!("{t}/{column}"), t, sid(schema), did.clone()],
            }
        }
        Target::Local { .. } => return None,
    };
    Some(path)
}

impl Sidebar {
    /// Shows `target` of `key`'s database: expands its ancestors, focuses
    /// and scrolls to its row, and opens its table as a preview tab.
    pub fn reveal(&mut self, key: &DbKey, target: &Target, cx: &mut Context<Self>) {
        let Some(path) = reveal_path(key, target) else {
            return;
        };
        let Some(state) = AppState::try_global(cx).cloned() else {
            return;
        };
        state.prefs.update(cx, |p, cx| {
            p.update(cx, |p| {
                for id in &path.expand {
                    p.set_expanded(id, true);
                }
            })
        });
        self.nodes = std::rc::Rc::new(Self::build_nodes(cx));
        if let Some(id) = path
            .focus
            .iter()
            .find(|id| self.nodes.iter().any(|n| &n.id == *id))
        {
            self.focus_row(id.clone(), cx);
        }
        if let Target::Table { schema, table, .. } | Target::Column { schema, table, .. } = target {
            let key = key.clone();
            state
                .workspaces
                .update(cx, |w, cx| w.open_table(key, schema, table, true, cx));
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key() -> DbKey {
        DbKey::new("c1", "boa_dev")
    }

    #[test]
    fn a_column_expands_down_to_its_table_and_focuses_its_row() {
        let path = reveal_path(
            &key(),
            &Target::Column {
                schema: "public".into(),
                table: "orders".into(),
                kind: TableKind::Table,
                column: "total".into(),
            },
        )
        .unwrap();
        assert_eq!(
            path.expand,
            [
                "c1",
                "c1/boa_dev",
                "c1/boa_dev/public",
                "c1/boa_dev/public/#table",
                "c1/boa_dev/public/#table/orders"
            ]
        );
        assert_eq!(path.focus[0], "c1/boa_dev/public/#table/orders/total");
    }

    #[test]
    fn views_and_schemas() {
        let view = reveal_path(
            &key(),
            &Target::Table {
                schema: "public".into(),
                table: "active".into(),
                kind: TableKind::View,
            },
        )
        .unwrap();
        assert_eq!(view.focus[0], "c1/boa_dev/public/#view/active");
        // Views hidden: the schema row instead.
        assert_eq!(view.focus[1], "c1/boa_dev/public");
        let schema = reveal_path(
            &key(),
            &Target::Schema {
                schema: "billing".into(),
            },
        )
        .unwrap();
        assert_eq!(schema.expand, ["c1", "c1/boa_dev"]);
        assert_eq!(schema.focus[0], "c1/boa_dev/billing");
        assert_eq!(
            reveal_path(
                &key(),
                &Target::Local {
                    kind: boa_core::sql::LocalKind::Alias,
                    range: 0..1
                }
            ),
            None
        );
    }
}
