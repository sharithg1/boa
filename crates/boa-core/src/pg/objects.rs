//! Functions, procedures, sequences, types, triggers and extensions: what
//! the explorer shows besides tables and views, and their DDL.
//!
//! Introspection reads each kind for all the picked schemas with one catalog
//! query (no per-object round trips), like `catalog.rs` does for indexes and
//! constraints. Objects that belong to an extension (`pg_depend.deptype =
//! 'e'`: citext's functions, PostGIS's types…) are left out; the extension
//! itself is listed per database ([`Pg::extensions`]).
//!
//! The DDL comes from the server's renderings (`pg_get_functiondef`,
//! `pg_get_triggerdef`, `format_type`, `pg_get_constraintdef`, the
//! `pg_sequence` parameters), identifiers and literals quoted by the server;
//! the assembly here is plain text work.

use super::{Pg, Schema};
use crate::error::{CmdError, CmdResult};
use crate::model::{
    Column, DbObject, Extension, Routine, RoutineKind, Sequence, Trigger, TypeKind, UserType,
};
use std::collections::HashMap;
use std::fmt::Write as _;
use tokio_postgres::{Client, Row};

/// Not part of an extension (`$oid` of a `$catalog` row).
macro_rules! not_from_extension {
    ($catalog:literal, $oid:literal) => {
        concat!(
            "not exists (select 1 from pg_depend dep where dep.classid = '",
            $catalog,
            "'::regclass and dep.objid = ",
            $oid,
            " and dep.deptype = 'e')"
        )
    };
}

/// Functions and procedures of the schemas `$1` (aggregates and window
/// functions are left out: `pg_get_functiondef` can't render them).
const ROUTINES: &str = concat!(
    r"
select n.nspname::text, p.proname::text, p.prokind::text,
       pg_get_function_identity_arguments(p.oid),
       case when p.prokind = 'f' then pg_get_function_result(p.oid) end,
       l.lanname::text, p.proargtypes::text
from pg_proc p
join pg_namespace n on n.oid = p.pronamespace
join pg_language l on l.oid = p.prolang
where p.prokind in ('f', 'p')
  and n.nspname = any($1)
  and ",
    not_from_extension!("pg_proc", "p.oid"),
    "
order by n.nspname, p.proname, 4"
);

/// Sequences of the schemas `$1`, with the column owning them (serial:
/// `deptype` `a`, identity: `i`).
const SEQUENCES: &str = concat!(
    r"
select n.nspname::text, c.relname::text, format_type(s.seqtypid, null),
       (select t.relname::text || '.' || a.attname::text
          from pg_depend d
          join pg_class t on t.oid = d.refobjid
          join pg_attribute a on a.attrelid = d.refobjid and a.attnum = d.refobjsubid
          where d.classid = 'pg_class'::regclass and d.objid = c.oid
            and d.refclassid = 'pg_class'::regclass and d.deptype in ('a', 'i')
          limit 1)
from pg_class c
join pg_namespace n on n.oid = c.relnamespace
join pg_sequence s on s.seqrelid = c.oid
where c.relkind = 'S'
  and n.nspname = any($1)
  and ",
    not_from_extension!("pg_class", "c.oid"),
    "
order by n.nspname, c.relname"
);

/// Enums (labels in order), domains (base type) and free-standing composite
/// types (attribute names and types) of the schemas `$1`.
const TYPES: &str = concat!(
    r"
select n.nspname::text, t.typname::text, t.typtype::text,
       array(select e.enumlabel::text from pg_enum e
             where e.enumtypid = t.oid order by e.enumsortorder),
       case when t.typtype = 'd' then format_type(t.typbasetype, t.typtypmod) end,
       array(select a.attname::text from pg_attribute a
             where a.attrelid = t.typrelid and a.attnum > 0 and not a.attisdropped
             order by a.attnum),
       array(select format_type(a.atttypid, a.atttypmod) from pg_attribute a
             where a.attrelid = t.typrelid and a.attnum > 0 and not a.attisdropped
             order by a.attnum)
from pg_type t
join pg_namespace n on n.oid = t.typnamespace
left join pg_class c on c.oid = t.typrelid
where (t.typtype in ('e', 'd') or (t.typtype = 'c' and c.relkind = 'c'))
  and n.nspname = any($1)
  and ",
    not_from_extension!("pg_type", "t.oid"),
    "
order by n.nspname, t.typname"
);

/// User triggers (not the internal ones behind foreign keys) of the tables
/// and views in the schemas `$1`; partitions aren't in the explorer.
const TRIGGERS: &str = r"
select n.nspname::text, c.relname::text, t.tgname::text,
       pg_get_triggerdef(t.oid, true), t.tgenabled = 'D'
from pg_trigger t
join pg_class c on c.oid = t.tgrelid
join pg_namespace n on n.oid = c.relnamespace
where not t.tgisinternal
  and not c.relispartition
  and n.nspname = any($1)
order by n.nspname, c.relname, t.tgname";

const EXTENSIONS: &str = r"
select e.extname::text, e.extversion, n.nspname::text
from pg_extension e
join pg_namespace n on n.oid = e.extnamespace
order by e.extname";

fn text(r: &Row, i: usize) -> Option<String> {
    r.try_get::<_, Option<String>>(i).ok().flatten()
}

fn texts(r: &Row, i: usize) -> Vec<String> {
    r.try_get::<_, Option<Vec<Option<String>>>>(i)
        .ok()
        .flatten()
        .unwrap_or_default()
        .into_iter()
        .flatten()
        .collect()
}

/// Rows keyed by (schema, name) or (schema, table); `None` for one that
/// doesn't decode (a concurrently dropped object), never a panic.
fn routine_row(r: &Row) -> Option<(String, Routine)> {
    Some((
        text(r, 0)?,
        Routine {
            name: text(r, 1)?,
            kind: RoutineKind::from_prokind(&text(r, 2)?)?,
            args: text(r, 3).unwrap_or_default(),
            result: text(r, 4),
            language: text(r, 5).unwrap_or_default(),
            arg_types: text(r, 6).unwrap_or_default(),
        },
    ))
}

fn sequence_row(r: &Row) -> Option<(String, Sequence)> {
    Some((
        text(r, 0)?,
        Sequence {
            name: text(r, 1)?,
            ty: text(r, 2).unwrap_or_default(),
            owned_by: text(r, 3),
        },
    ))
}

fn type_row(r: &Row) -> Option<(String, UserType)> {
    let names = texts(r, 5);
    let types = texts(r, 6);
    Some((
        text(r, 0)?,
        UserType {
            name: text(r, 1)?,
            kind: TypeKind::from_typtype(&text(r, 2)?)?,
            labels: texts(r, 3),
            base_type: text(r, 4),
            attributes: names
                .into_iter()
                .zip(types)
                .map(|(name, ty)| Column {
                    name,
                    ty,
                    nullable: true,
                    ..Column::default()
                })
                .collect(),
        },
    ))
}

fn trigger_row(r: &Row) -> Option<((String, String), Trigger)> {
    Some((
        (text(r, 0)?, text(r, 1)?),
        Trigger {
            name: text(r, 2)?,
            definition: text(r, 3).unwrap_or_default(),
            disabled: r
                .try_get::<_, Option<bool>>(4)
                .ok()
                .flatten()
                .unwrap_or(false),
        },
    ))
}

/// What [`attach_objects`] puts on the schemas.
#[derive(Debug, Default)]
pub(super) struct Objects {
    pub routines: Vec<(String, Routine)>,
    pub sequences: Vec<(String, Sequence)>,
    pub types: Vec<(String, UserType)>,
    pub triggers: Vec<((String, String), Trigger)>,
}

/// Puts routines, sequences and types on their schemas and triggers on
/// their tables; rows for schemas or tables not in `schemas` are dropped.
pub(super) fn attach_objects(schemas: &mut [Schema], objects: Objects) {
    let by: HashMap<String, usize> = schemas
        .iter()
        .enumerate()
        .map(|(i, sc)| (sc.name.clone(), i))
        .collect();
    for (schema, r) in objects.routines {
        if let Some(&i) = by.get(&schema) {
            schemas[i].routines.push(r);
        }
    }
    for (schema, s) in objects.sequences {
        if let Some(&i) = by.get(&schema) {
            schemas[i].sequences.push(s);
        }
    }
    for (schema, t) in objects.types {
        if let Some(&i) = by.get(&schema) {
            schemas[i].types.push(t);
        }
    }
    for ((schema, table), t) in objects.triggers {
        if let Some(&i) = by.get(&schema)
            && let Some(tb) = schemas[i].tables.iter_mut().find(|x| x.name == table)
        {
            tb.triggers.push(t);
        }
    }
}

/// When and on what a trigger fires, from its definition: `CREATE TRIGGER
/// touch BEFORE INSERT OR UPDATE ON public.t FOR EACH ROW …` gives `BEFORE
/// INSERT OR UPDATE`. Empty when the definition isn't in that shape.
pub fn trigger_events(definition: &str) -> String {
    let upper = definition.to_ascii_uppercase();
    let start = ["BEFORE ", "AFTER ", "INSTEAD OF "]
        .iter()
        .filter_map(|k| upper.find(&format!(" {k}")).map(|i| i + 1))
        .min();
    let Some(start) = start else {
        return String::new();
    };
    match upper[start..].find(" ON ") {
        Some(len) => definition[start..start + len].to_owned(),
        None => String::new(),
    }
}

// ── DDL ──────────────────────────────────────────────────────────────────

/// The overload whose input argument types (`proargtypes`, as text) are
/// `$3`: unlike `pg_get_function_identity_arguments`, not rendered through
/// the session's search path, which a console may have changed.
const DDL_ROUTINE: &str = r"
select pg_get_functiondef(p.oid), p.prokind::text,
       quote_ident(n.nspname) || '.' || quote_ident(p.proname)
         || '(' || pg_get_function_identity_arguments(p.oid) || ')',
       quote_literal(obj_description(p.oid, 'pg_proc'))
from pg_proc p
join pg_namespace n on n.oid = p.pronamespace
where n.nspname = $1 and p.proname = $2 and p.prokind in ('f', 'p')
  and p.proargtypes::text = $3";

const DDL_SEQUENCE: &str = r"
select quote_ident(n.nspname) || '.' || quote_ident(c.relname), c.relpersistence::text,
       format_type(s.seqtypid, null), s.seqstart, s.seqincrement, s.seqmin, s.seqmax,
       s.seqcache, s.seqcycle,
       (select d.deptype::text from pg_depend d
          where d.classid = 'pg_class'::regclass and d.objid = c.oid
            and d.refclassid = 'pg_class'::regclass and d.deptype in ('a', 'i') limit 1),
       (select quote_ident(tn.nspname) || '.' || quote_ident(t.relname) || '.'
               || quote_ident(a.attname)
          from pg_depend d
          join pg_class t on t.oid = d.refobjid
          join pg_namespace tn on tn.oid = t.relnamespace
          join pg_attribute a on a.attrelid = d.refobjid and a.attnum = d.refobjsubid
          where d.classid = 'pg_class'::regclass and d.objid = c.oid
            and d.refclassid = 'pg_class'::regclass and d.deptype in ('a', 'i') limit 1),
       quote_literal(obj_description(c.oid, 'pg_class'))
from pg_class c
join pg_namespace n on n.oid = c.relnamespace
join pg_sequence s on s.seqrelid = c.oid
where n.nspname = $1 and c.relname = $2 and c.relkind = 'S'";

const DDL_TYPE: &str = r"
select t.oid, t.typtype::text, t.typrelid,
       quote_ident(n.nspname) || '.' || quote_ident(t.typname),
       case when t.typtype = 'd' then format_type(t.typbasetype, t.typtypmod) end,
       t.typnotnull, t.typdefault,
       quote_literal(obj_description(t.oid, 'pg_type'))
from pg_type t
join pg_namespace n on n.oid = t.typnamespace
left join pg_class c on c.oid = t.typrelid
where n.nspname = $1 and t.typname = $2
  and (t.typtype in ('e', 'd') or (t.typtype = 'c' and c.relkind = 'c'))";

const DDL_ENUM_LABELS: &str = r"
select quote_literal(e.enumlabel::text) from pg_enum e
where e.enumtypid = $1 order by e.enumsortorder";

const DDL_DOMAIN_CHECKS: &str = r"
select quote_ident(c.conname), pg_get_constraintdef(c.oid, true)
from pg_constraint c where c.contypid = $1 order by c.conname";

const DDL_ATTRIBUTES: &str = r"
select quote_ident(a.attname), format_type(a.atttypid, a.atttypmod),
       quote_literal(col_description(a.attrelid, a.attnum))
from pg_attribute a
where a.attrelid = $1 and a.attnum > 0 and not a.attisdropped
order by a.attnum";

const DDL_TRIGGER: &str = r"
select pg_get_triggerdef(t.oid, true), t.tgenabled::text,
       quote_ident(t.tgname), quote_ident(n.nspname) || '.' || quote_ident(c.relname),
       quote_literal(obj_description(t.oid, 'pg_trigger'))
from pg_trigger t
join pg_class c on c.oid = t.tgrelid
join pg_namespace n on n.oid = c.relnamespace
where n.nspname = $1 and c.relname = $2 and t.tgname = $3 and not t.tgisinternal";

const DDL_EXTENSION: &str = r"
select quote_ident(e.extname), quote_ident(n.nspname), quote_literal(e.extversion),
       quote_literal(obj_description(e.oid, 'pg_extension'))
from pg_extension e
join pg_namespace n on n.oid = e.extnamespace
where e.extname = $1";

/// A `pg_get_*def` rendering as one statement ending in `;` and a newline.
fn statement(def: &str) -> String {
    format!("{};\n", def.trim_end().trim_end_matches(';').trim_end())
}

/// `out` and then, after a blank line, `COMMENT ON {what} {name} IS …;`.
fn with_comment(mut out: String, what: &str, name: &str, comment: Option<&str>) -> String {
    if let Some(c) = comment {
        let _ = write!(out, "\nCOMMENT ON {what} {name} IS {c};\n");
    }
    out
}

/// `pg_get_functiondef`'s `CREATE OR REPLACE …` and the comment.
/// `signature` is the quoted `schema.name(args)`.
pub(crate) fn routine_ddl(
    def: &str,
    procedure: bool,
    signature: &str,
    comment: Option<&str>,
) -> String {
    let what = if procedure { "PROCEDURE" } else { "FUNCTION" };
    with_comment(statement(def), what, signature, comment)
}

/// A sequence's parameters (`pg_sequence`).
#[derive(Debug, Default)]
pub(crate) struct SequenceParts {
    /// Quoted `schema.name`.
    pub qualified: String,
    pub unlogged: bool,
    pub ty: String,
    pub start: i64,
    pub increment: i64,
    pub min: i64,
    pub max: i64,
    pub cache: i64,
    pub cycle: bool,
    /// The owning column (quoted `schema.table.column`) and whether it is
    /// an identity column (whose sequence comes with the table).
    pub owner: Option<(String, bool)>,
    pub comment: Option<String>,
}

pub(crate) fn sequence_ddl(p: &SequenceParts) -> String {
    let mut out = String::new();
    if let Some((column, true)) = &p.owner {
        let _ = writeln!(
            out,
            "-- The identity sequence of {column}: it is created with the table."
        );
    }
    let unlogged = if p.unlogged { "UNLOGGED " } else { "" };
    let _ = write!(
        out,
        "CREATE {unlogged}SEQUENCE {}\n    AS {}\n    START WITH {}\n    INCREMENT BY {}\n    MINVALUE {}\n    MAXVALUE {}\n    CACHE {}",
        p.qualified, p.ty, p.start, p.increment, p.min, p.max, p.cache
    );
    if p.cycle {
        out.push_str("\n    CYCLE");
    }
    out.push_str(";\n");
    if let Some((column, false)) = &p.owner {
        let _ = write!(out, "\nALTER SEQUENCE {} OWNED BY {column};\n", p.qualified);
    }
    with_comment(out, "SEQUENCE", &p.qualified, p.comment.as_deref())
}

/// What a type's DDL is made of.
#[derive(Debug, Default)]
pub(crate) struct TypeParts {
    /// Quoted `schema.name`.
    pub qualified: String,
    pub kind: TypeKind,
    /// Enums: quoted literals.
    pub labels: Vec<String>,
    /// Domains.
    pub base_type: String,
    pub not_null: bool,
    pub default: Option<String>,
    /// Domains: (quoted name, `CHECK (…)`).
    pub checks: Vec<(String, String)>,
    /// Composite types: (quoted name, type, quoted comment).
    pub attributes: Vec<(String, String, Option<String>)>,
    pub comment: Option<String>,
}

pub(crate) fn type_ddl(p: &TypeParts) -> String {
    let q = &p.qualified;
    let mut out = String::new();
    let what = match p.kind {
        TypeKind::Enum => {
            if p.labels.is_empty() {
                let _ = writeln!(out, "CREATE TYPE {q} AS ENUM ();");
            } else {
                let _ = writeln!(
                    out,
                    "CREATE TYPE {q} AS ENUM (\n    {}\n);",
                    p.labels.join(",\n    ")
                );
            }
            "TYPE"
        }
        TypeKind::Composite => {
            let lines: Vec<String> = p
                .attributes
                .iter()
                .map(|(name, ty, _)| format!("{name} {ty}"))
                .collect();
            if lines.is_empty() {
                let _ = writeln!(out, "CREATE TYPE {q} AS ();");
            } else {
                let _ = writeln!(
                    out,
                    "CREATE TYPE {q} AS (\n    {}\n);",
                    lines.join(",\n    ")
                );
            }
            "TYPE"
        }
        TypeKind::Domain => {
            let _ = write!(out, "CREATE DOMAIN {q} AS {}", p.base_type);
            if let Some(d) = &p.default {
                let _ = write!(out, "\n    DEFAULT {d}");
            }
            if p.not_null {
                out.push_str("\n    NOT NULL");
            }
            for (name, def) in &p.checks {
                // NOT NULL constraints (Postgres 17+) are `not_null` already.
                if def.eq_ignore_ascii_case("NOT NULL") {
                    continue;
                }
                let _ = write!(out, "\n    CONSTRAINT {name} {def}");
            }
            out.push_str(";\n");
            "DOMAIN"
        }
    };
    let mut out = with_comment(out, what, q, p.comment.as_deref());
    let columns: Vec<String> = p
        .attributes
        .iter()
        .filter_map(|(name, _, c)| {
            c.as_ref()
                .map(|c| format!("COMMENT ON COLUMN {q}.{name} IS {c};"))
        })
        .collect();
    if !columns.is_empty() {
        if p.comment.is_none() {
            out.push('\n');
        }
        for c in columns {
            out.push_str(&c);
            out.push('\n');
        }
    }
    out
}

/// `pg_get_triggerdef`, then `ALTER TABLE … DISABLE TRIGGER` (or `ENABLE
/// REPLICA` / `ALWAYS`) when it isn't plainly enabled, then the comment.
pub(crate) fn trigger_ddl(
    def: &str,
    enabled: &str,
    name: &str,
    table: &str,
    comment: Option<&str>,
) -> String {
    let mut out = statement(def);
    let state = match enabled {
        "D" => Some("DISABLE"),
        "R" => Some("ENABLE REPLICA"),
        "A" => Some("ENABLE ALWAYS"),
        _ => None,
    };
    if let Some(state) = state {
        let _ = writeln!(out, "ALTER TABLE {table} {state} TRIGGER {name};");
    }
    with_comment(out, "TRIGGER", &format!("{name} ON {table}"), comment)
}

pub(crate) fn extension_ddl(
    name: &str,
    schema: &str,
    version: &str,
    comment: Option<&str>,
) -> String {
    with_comment(
        format!("CREATE EXTENSION IF NOT EXISTS {name} WITH SCHEMA {schema} VERSION {version};\n"),
        "EXTENSION",
        name,
        comment,
    )
}

/// Routines, sequences and types of the picked schemas and the triggers of
/// their tables, for [`attach_objects`]. The queries are sent at once on the
/// session's connection.
pub(super) async fn read_objects(client: &Client, only: &[String]) -> CmdResult<Objects> {
    let (routines, sequences, types, triggers) = futures_util::future::try_join4(
        client.query(ROUTINES, &[&only]),
        client.query(SEQUENCES, &[&only]),
        client.query(TYPES, &[&only]),
        client.query(TRIGGERS, &[&only]),
    )
    .await?;
    Ok(Objects {
        routines: routines.iter().filter_map(routine_row).collect(),
        sequences: sequences.iter().filter_map(sequence_row).collect(),
        types: types.iter().filter_map(type_row).collect(),
        triggers: triggers.iter().filter_map(trigger_row).collect(),
    })
}

impl Pg {
    /// The database's extensions, by name.
    pub async fn extensions(&self, id: &str, database: &str) -> CmdResult<Vec<Extension>> {
        self.read(id, database, |s| async move {
            Ok(s.client
                .query(EXTENSIONS, &[])
                .await?
                .iter()
                .filter_map(|r| {
                    Some(Extension {
                        name: text(r, 0)?,
                        version: text(r, 1).unwrap_or_default(),
                        schema: text(r, 2).unwrap_or_default(),
                    })
                })
                .collect())
        })
        .await
    }

    /// DDL of any object the explorer shows (tables: [`Pg::table_ddl`]).
    pub async fn object_ddl(
        &self,
        id: &str,
        database: &str,
        object: &DbObject,
    ) -> CmdResult<String> {
        if let DbObject::Table { schema, name } = object {
            return self.table_ddl(id, database, schema, name).await;
        }
        self.read(id, database, |s| async move {
            object_ddl_on(&s.client, object).await
        })
        .await
    }
}

fn not_found(object: &DbObject) -> CmdError {
    CmdError::msg(format!("{} not found", object.display_name()))
}

/// DDL of one object other than a table, read with `c`.
async fn object_ddl_on(c: &Client, object: &DbObject) -> CmdResult<String> {
    let missing = || not_found(object);
    match object {
        DbObject::Table { .. } => Err(missing()),
        DbObject::Routine {
            schema,
            name,
            arg_types,
            ..
        } => {
            let r = c
                .query_opt(DDL_ROUTINE, &[schema, name, arg_types])
                .await?
                .ok_or_else(missing)?;
            let def: String = r.get(0);
            let kind: String = r.get(1);
            let signature: String = r.get(2);
            let comment: Option<String> = r.get(3);
            Ok(routine_ddl(
                &def,
                kind == "p",
                &signature,
                comment.as_deref(),
            ))
        }
        DbObject::Sequence { schema, name } => {
            let r = c
                .query_opt(DDL_SEQUENCE, &[schema, name])
                .await?
                .ok_or_else(missing)?;
            let deptype: Option<String> = r.get(9);
            let owner: Option<String> = r.get(10);
            Ok(sequence_ddl(&SequenceParts {
                qualified: r.get(0),
                unlogged: r.get::<_, String>(1) == "u",
                ty: r.get(2),
                start: r.get(3),
                increment: r.get(4),
                min: r.get(5),
                max: r.get(6),
                cache: r.get(7),
                cycle: r.get(8),
                owner: owner.map(|o| (o, deptype.as_deref() == Some("i"))),
                comment: r.get(11),
            }))
        }
        DbObject::Type { schema, name } => {
            let r = c
                .query_opt(DDL_TYPE, &[schema, name])
                .await?
                .ok_or_else(missing)?;
            let oid: u32 = r.get(0);
            let relid: u32 = r.get(2);
            let kind = TypeKind::from_typtype(&r.get::<_, String>(1)).ok_or_else(missing)?;
            let mut p = TypeParts {
                qualified: r.get(3),
                kind,
                base_type: r.get::<_, Option<String>>(4).unwrap_or_default(),
                not_null: r.get(5),
                default: r.get(6),
                comment: r.get(7),
                ..TypeParts::default()
            };
            match kind {
                TypeKind::Enum => {
                    p.labels = c
                        .query(DDL_ENUM_LABELS, &[&oid])
                        .await?
                        .iter()
                        .map(|r| r.get(0))
                        .collect();
                }
                TypeKind::Domain => {
                    p.checks = c
                        .query(DDL_DOMAIN_CHECKS, &[&oid])
                        .await?
                        .iter()
                        .map(|r| (r.get(0), r.get(1)))
                        .collect();
                }
                TypeKind::Composite => {
                    p.attributes = c
                        .query(DDL_ATTRIBUTES, &[&relid])
                        .await?
                        .iter()
                        .map(|r| (r.get(0), r.get(1), r.get(2)))
                        .collect();
                }
            }
            Ok(type_ddl(&p))
        }
        DbObject::Trigger {
            schema,
            table,
            name,
        } => {
            let r = c
                .query_opt(DDL_TRIGGER, &[schema, table, name])
                .await?
                .ok_or_else(missing)?;
            let def: Option<String> = r.get(0);
            let enabled: String = r.get(1);
            let name: String = r.get(2);
            let table: String = r.get(3);
            let comment: Option<String> = r.get(4);
            Ok(trigger_ddl(
                &def.unwrap_or_default(),
                &enabled,
                &name,
                &table,
                comment.as_deref(),
            ))
        }
        DbObject::Extension { name } => {
            let r = c
                .query_opt(DDL_EXTENSION, &[name])
                .await?
                .ok_or_else(missing)?;
            let (name, schema, version): (String, String, String) = (r.get(0), r.get(1), r.get(2));
            let comment: Option<String> = r.get(3);
            Ok(extension_ddl(&name, &schema, &version, comment.as_deref()))
        }
    }
}

#[cfg(test)]
#[path = "objects_tests.rs"]
mod tests;
