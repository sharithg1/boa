//! The catalog and result shapes shared by the whole crate: what the
//! backend returns (`pg`: `Pg::query` / `Backend::run_query`,
//! `introspect`) is what completion (`sql`) and the grid logic (`grid`:
//! copy-as, edits, table metadata) take, without conversion.
//!
//! They serialize (camelCase) as the Tauri app's IPC did: `Table::kind` is
//! `"table"` / `"view"`, `Constraint::kind` the `contype` letter.

use crate::tx::TxState;
use serde::Serialize;

/// One cell: Postgres's text rendering of the value, or `None` for NULL.
pub type Value = Option<String>;

/// A result column: its name and the driver's type name (`int4`, `_text`…).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ResultColumn {
    pub name: String,
    #[serde(rename = "type")]
    pub ty: String,
}

impl ResultColumn {
    pub fn new(name: impl Into<String>, ty: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            ty: ty.into(),
        }
    }
}

/// A page of a query's result (`Backend::run_query`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QueryResult {
    pub columns: Vec<ResultColumn>,
    pub rows: Vec<Vec<Value>>,
    /// Rows affected (or returned) as the server reported it.
    pub affected: Option<u64>,
    /// More rows existed after this page.
    pub truncated: bool,
    /// Read-only cursor statement: other pages can be fetched by re-running
    /// it with an offset. False for DML (`INSERT … RETURNING`), which must
    /// never be re-run.
    pub pageable: bool,
    pub ms: u64,
    /// Transaction state after the statement.
    pub tx: TxState,
}

/// A schema and the objects in it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Schema {
    pub name: String,
    pub tables: Vec<Table>,
    /// Postgres: functions and procedures (not aggregates or window
    /// functions), extensions' own left out. By name, then arguments.
    pub routines: Vec<Routine>,
    /// Postgres: sequences, extensions' own left out.
    pub sequences: Vec<Sequence>,
    /// Postgres: enums, domains and composite types (not tables' row
    /// types), extensions' own left out.
    pub types: Vec<UserType>,
}

/// Table, view or materialized view. Serializes as `"table"` / `"view"` /
/// `"materializedView"`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum TableKind {
    #[default]
    Table,
    View,
    MaterializedView,
}

impl TableKind {
    /// From `pg_class.relkind`: `v` a view, `m` a materialized view,
    /// anything else a table.
    pub fn from_relkind(relkind: &str) -> Self {
        match relkind {
            "v" => Self::View,
            "m" => Self::MaterializedView,
            _ => Self::Table,
        }
    }

    /// `"table"`, `"view"` or `"materialized view"`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Table => "table",
            Self::View => "view",
            Self::MaterializedView => "materialized view",
        }
    }

    /// A view or a materialized view: read-only, defined by a query.
    pub fn is_view(self) -> bool {
        matches!(self, Self::View | Self::MaterializedView)
    }
}

/// `pg_proc.prokind` of what the explorer lists.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum RoutineKind {
    /// `f`
    #[default]
    Function,
    /// `p`
    Procedure,
}

impl RoutineKind {
    /// From `pg_proc.prokind` (`f`, `p`); aggregates and window functions
    /// are not listed.
    pub fn from_prokind(prokind: &str) -> Option<Self> {
        match prokind {
            "f" => Some(Self::Function),
            "p" => Some(Self::Procedure),
            _ => None,
        }
    }
}

/// A function or procedure (one overload).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Routine {
    pub name: String,
    pub kind: RoutineKind,
    /// The arguments that identify the overload, as Postgres renders them
    /// (`pg_get_function_identity_arguments`: `a integer, VARIADIC b text[]`).
    /// For display: types outside the search path are qualified, so the
    /// rendering changes with it.
    pub args: String,
    /// The input argument types' OIDs (`proargtypes`, `23 25`): what tells
    /// overloads apart whatever the session's search path.
    pub arg_types: String,
    /// What it returns (`pg_get_function_result`: `integer`, `SETOF
    /// orders`, `TABLE(id bigint)`); none for a procedure.
    pub result: Option<String>,
    /// `plpgsql`, `sql`, `c`, …
    pub language: String,
}

impl Routine {
    /// `name(args)`: its label in the explorer, and how it is told apart
    /// from its overloads. The default `IN` mode is left out (Postgres
    /// writes it for procedures: `IN a integer`); `OUT`, `INOUT` and
    /// `VARIADIC` stay.
    pub fn signature(&self) -> String {
        let args: Vec<&str> = split_args(&self.args)
            .into_iter()
            .map(|a| a.strip_prefix("IN ").unwrap_or(a))
            .collect();
        format!("{}({})", self.name, args.join(", "))
    }
}

/// `pg_get_function_identity_arguments` split at its top-level commas (not
/// those inside `numeric(10,2)` or a quoted name), each argument trimmed.
fn split_args(args: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let (mut depth, mut quoted, mut start) = (0usize, false, 0);
    for (i, c) in args.char_indices() {
        match c {
            '"' => quoted = !quoted,
            '(' if !quoted => depth += 1,
            ')' if !quoted => depth = depth.saturating_sub(1),
            ',' if !quoted && depth == 0 => {
                out.push(args[start..i].trim());
                start = i + 1;
            }
            _ => {}
        }
    }
    let last = args[start..].trim();
    if !last.is_empty() || !out.is_empty() {
        out.push(last);
    }
    out
}

/// A sequence.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Sequence {
    pub name: String,
    /// `bigint`, `integer` or `smallint`.
    #[serde(rename = "type")]
    pub ty: String,
    /// The column it belongs to (`orders.id`: serial or identity), if any.
    pub owned_by: Option<String>,
}

/// What kind of type a [`UserType`] is (`pg_type.typtype`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum TypeKind {
    /// `e`
    #[default]
    Enum,
    /// `d`
    Domain,
    /// `c` (a free-standing composite type, not a table's row type).
    Composite,
}

impl TypeKind {
    /// From `pg_type.typtype` (`e`, `d`, `c`).
    pub fn from_typtype(typtype: &str) -> Option<Self> {
        match typtype {
            "e" => Some(Self::Enum),
            "d" => Some(Self::Domain),
            "c" => Some(Self::Composite),
            _ => None,
        }
    }

    /// `"enum"`, `"domain"` or `"composite"`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Enum => "enum",
            Self::Domain => "domain",
            Self::Composite => "composite",
        }
    }
}

/// A user-defined type: an enum, a domain or a composite type.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UserType {
    pub name: String,
    pub kind: TypeKind,
    /// Enums: the labels, in their sort order.
    pub labels: Vec<String>,
    /// Domains: the underlying type (`format_type`: `numeric(10,2)`).
    pub base_type: Option<String>,
    /// Composite types: the attributes (`name`, `ty`; always nullable).
    pub attributes: Vec<Column>,
}

/// A trigger on a table (not the internal ones behind foreign keys).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Trigger {
    pub name: String,
    /// `CREATE TRIGGER …` (`pg_get_triggerdef(oid, true)`).
    pub definition: String,
    /// `ALTER TABLE … DISABLE TRIGGER` was run on it.
    pub disabled: bool,
}

/// An extension installed in a database.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Extension {
    pub name: String,
    pub version: String,
    /// The schema its objects live in.
    pub schema: String,
}

/// A database object whose DDL can be shown (`Backend::object_ddl`).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum DbObject {
    /// A table, view, materialized view or foreign table.
    Table {
        schema: String,
        name: String,
    },
    /// A function or procedure: `arg_types` ([`Routine::arg_types`]) tells
    /// the overload, `args` ([`Routine::args`]) names it in messages.
    Routine {
        schema: String,
        name: String,
        args: String,
        arg_types: String,
    },
    Sequence {
        schema: String,
        name: String,
    },
    /// An enum, domain or composite type.
    Type {
        schema: String,
        name: String,
    },
    Trigger {
        schema: String,
        table: String,
        name: String,
    },
    Extension {
        name: String,
    },
}

impl DbObject {
    /// How a message names it: `public.users`, `public.f(a integer)`,
    /// `audit on public.users`, `pgcrypto`.
    pub fn display_name(&self) -> String {
        match self {
            Self::Table { schema, name }
            | Self::Sequence { schema, name }
            | Self::Type { schema, name } => format!("{schema}.{name}"),
            Self::Routine {
                schema, name, args, ..
            } => format!("{schema}.{name}({args})"),
            Self::Trigger {
                schema,
                table,
                name,
            } => format!("{name} on {schema}.{table}"),
            Self::Extension { name } => name.clone(),
        }
    }
}

/// A table or view with its columns and (tables) keys.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Table {
    pub name: String,
    pub kind: TableKind,
    /// Approximate row count (planner estimate).
    pub rows: i64,
    pub size_bytes: i64,
    pub columns: Vec<Column>,
    /// Tables and materialized views: every index, the primary key's too.
    pub indexes: Vec<Index>,
    /// Tables: primary key, unique, foreign key, check and exclusion constraints.
    pub constraints: Vec<Constraint>,
    /// Postgres tables and views: their triggers, by name.
    pub triggers: Vec<Trigger>,
}

/// A column of a table or view.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Column {
    pub name: String,
    /// Type as Postgres formats it (`integer`, `character varying(20)`…).
    #[serde(rename = "type")]
    pub ty: String,
    pub nullable: bool,
    /// Part of the primary key.
    pub pk: bool,
    pub default: Option<String>,
}

/// An index.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Index {
    pub name: String,
    /// Key columns in order: a column name, or the expression for an
    /// expression column (`lower(email)`). INCLUDE columns are left out.
    pub columns: Vec<String>,
    pub unique: bool,
    pub primary: bool,
    /// `CREATE [UNIQUE] INDEX … ON … USING …` (`pg_get_indexdef`).
    pub definition: String,
}

/// `pg_constraint.contype`. Serializes as the letter.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
pub enum ConstraintKind {
    /// `p`
    #[serde(rename = "p")]
    PrimaryKey,
    /// `u`
    #[serde(rename = "u")]
    Unique,
    /// `f`
    #[serde(rename = "f")]
    ForeignKey,
    /// `c`
    #[serde(rename = "c")]
    Check,
    /// `x`
    #[serde(rename = "x")]
    Exclusion,
}

impl ConstraintKind {
    /// The `contype` letter: `p`, `u`, `f`, `c` or `x`.
    pub fn code(self) -> char {
        match self {
            Self::PrimaryKey => 'p',
            Self::Unique => 'u',
            Self::ForeignKey => 'f',
            Self::Check => 'c',
            Self::Exclusion => 'x',
        }
    }

    /// From a `contype` letter (`p`, `u`, `f`, `c`, `x`).
    pub fn from_code(code: &str) -> Option<Self> {
        Some(match code {
            "p" => Self::PrimaryKey,
            "u" => Self::Unique,
            "f" => Self::ForeignKey,
            "c" => Self::Check,
            "x" => Self::Exclusion,
            _ => return None,
        })
    }
}

/// A table constraint.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Constraint {
    pub name: String,
    pub kind: ConstraintKind,
    /// `PRIMARY KEY (id)`, `FOREIGN KEY (org_id) REFERENCES orgs(id)`, …
    /// (`pg_get_constraintdef`).
    pub definition: String,
    /// The constrained columns (`conkey`), in order.
    pub columns: Vec<String>,
    /// Foreign keys only: the referenced table and columns.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub references: Option<ForeignRef>,
}

/// The target of a foreign key.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ForeignRef {
    pub schema: String,
    pub table: String,
    /// Referenced columns, in the order of the constraint's local columns.
    pub columns: Vec<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kinds_round_trip_and_serialize_as_before() {
        for k in [
            ConstraintKind::PrimaryKey,
            ConstraintKind::Unique,
            ConstraintKind::ForeignKey,
            ConstraintKind::Check,
            ConstraintKind::Exclusion,
        ] {
            let code = k.code().to_string();
            assert_eq!(ConstraintKind::from_code(&code), Some(k));
            assert_eq!(serde_json::to_value(k).unwrap(), code.as_str());
        }
        assert_eq!(ConstraintKind::from_code("n"), None);
        for (relkind, kind) in [
            ("r", TableKind::Table),
            ("p", TableKind::Table),
            ("f", TableKind::Table),
            ("v", TableKind::View),
        ] {
            assert_eq!(TableKind::from_relkind(relkind), kind);
            assert_eq!(serde_json::to_value(kind).unwrap(), kind.as_str());
        }
        let matview = TableKind::from_relkind("m");
        assert_eq!(matview, TableKind::MaterializedView);
        assert!(matview.is_view() && TableKind::View.is_view() && !TableKind::Table.is_view());
        assert_eq!(serde_json::to_value(matview).unwrap(), "materializedView");
        let t = serde_json::to_value(Table {
            name: "t".into(),
            columns: vec![Column {
                name: "id".into(),
                ty: "int".into(),
                ..Column::default()
            }],
            ..Table::default()
        })
        .unwrap();
        assert_eq!(t["kind"], "table");
        assert_eq!(t["sizeBytes"], 0);
        assert_eq!(t["columns"][0]["type"], "int");
    }

    #[test]
    fn object_kinds_and_names() {
        assert_eq!(RoutineKind::from_prokind("f"), Some(RoutineKind::Function));
        assert_eq!(RoutineKind::from_prokind("p"), Some(RoutineKind::Procedure));
        assert_eq!(RoutineKind::from_prokind("a"), None);
        assert_eq!(RoutineKind::from_prokind("w"), None);
        for (code, kind) in [
            ("e", TypeKind::Enum),
            ("d", TypeKind::Domain),
            ("c", TypeKind::Composite),
        ] {
            assert_eq!(TypeKind::from_typtype(code), Some(kind));
        }
        assert_eq!(TypeKind::from_typtype("b"), None);
        let f = Routine {
            name: "add".into(),
            args: "a integer, b integer".into(),
            ..Routine::default()
        };
        assert_eq!(f.signature(), "add(a integer, b integer)");
        let sig = |args: &str| {
            Routine {
                name: "p".into(),
                args: args.into(),
                ..Routine::default()
            }
            .signature()
        };
        assert_eq!(sig(""), "p()");
        assert_eq!(
            sig("IN counter text, IN step integer"),
            "p(counter text, step integer)"
        );
        assert_eq!(
            sig("IN x numeric(10,2), INOUT y integer, OUT z text, VARIADIC v text[]"),
            "p(x numeric(10,2), INOUT y integer, OUT z text, VARIADIC v text[])"
        );
        assert_eq!(
            sig("IN \"IN a, b\" integer, integer"),
            "p(\"IN a, b\" integer, integer)"
        );
        let name = |o: DbObject| o.display_name();
        assert_eq!(
            name(DbObject::Routine {
                schema: "public".into(),
                name: "add".into(),
                args: "a integer".into(),
                arg_types: "23".into()
            }),
            "public.add(a integer)"
        );
        assert_eq!(
            name(DbObject::Trigger {
                schema: "public".into(),
                table: "users".into(),
                name: "touch".into()
            }),
            "touch on public.users"
        );
        assert_eq!(
            name(DbObject::Sequence {
                schema: "s".into(),
                name: "q".into()
            }),
            "s.q"
        );
        assert_eq!(
            name(DbObject::Extension {
                name: "pgcrypto".into()
            }),
            "pgcrypto"
        );
    }
}
