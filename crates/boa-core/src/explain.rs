//! EXPLAIN plans for the console (Postgres only): the statement to send
//! ([`explain_sql`]), the server's JSON plan read into a flat tree of
//! [`PlanNode`]s ([`Plan::parse`]), what the viewer derives from it (each
//! node's own time and cost, its share of the whole, how far the row
//! estimate was off) and a psql-style text rendering ([`Plan::to_text`]).
//! Pure: no I/O. `Pg::explain_with` runs it (see its docs for the
//! transaction handling: EXPLAIN ANALYZE is always rolled back).
//!
//! The text plan is rendered from the JSON rather than asked for again, so
//! EXPLAIN ANALYZE runs the statement once. It follows psql's layout (node
//! lines, `->` arrows, detail lines) closely but not byte for byte; the raw
//! JSON is kept for copying.

use std::collections::HashMap;

use indexmap::IndexMap;
use serde::Deserialize;
use serde_json::Value;

use crate::sql::statements::split_statements;
use crate::tx::TxState;

#[cfg(test)]
mod tests;

/// Plain EXPLAIN (plans only) or EXPLAIN ANALYZE (runs the statement).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ExplainMode {
    Plan,
    Analyze,
}

impl ExplainMode {
    /// The EXPLAIN options sent with it.
    pub fn options(self) -> &'static str {
        match self {
            Self::Plan => "FORMAT JSON, VERBOSE, COSTS, SETTINGS",
            Self::Analyze => "FORMAT JSON, VERBOSE, COSTS, SETTINGS, ANALYZE, BUFFERS, TIMING",
        }
    }

    /// "Explain" / "Explain Analyze".
    pub fn title(self) -> &'static str {
        match self {
            Self::Plan => "Explain",
            Self::Analyze => "Explain Analyze",
        }
    }
}

/// First keywords EXPLAIN accepts (CREATE only as `CREATE TABLE … AS` /
/// `CREATE MATERIALIZED VIEW`, which the server checks).
const EXPLAINABLE: &[&str] = &[
    "select", "with", "values", "table", "insert", "update", "delete", "merge", "execute",
    "declare", "create",
];

/// First keyword of a statement, lower-cased, skipping comments and parentheses.
pub(crate) fn leading_keyword(sql: &str) -> String {
    let mut s = sql.trim_start();
    loop {
        if let Some(rest) = s.strip_prefix("--") {
            s = rest.split_once('\n').map_or("", |(_, r)| r).trim_start();
        } else if let Some(rest) = s.strip_prefix("/*") {
            s = rest.split_once("*/").map_or("", |(_, r)| r).trim_start();
        } else if let Some(rest) = s.strip_prefix('(') {
            s = rest.trim_start();
        } else {
            break;
        }
    }
    s.chars()
        .take_while(|c| c.is_ascii_alphabetic())
        .collect::<String>()
        .to_ascii_lowercase()
}

/// A typed `EXPLAIN …` that Boa can show as a plan: the mode it asks for
/// (ANALYZE or not) and the statement it explains. `EXPLAIN ANALYZE x`,
/// `EXPLAIN VERBOSE x` and `EXPLAIN (ANALYZE, BUFFERS) x` qualify; `None`
/// when `statement` is no EXPLAIN, or sets its own `FORMAT` or
/// `GENERIC_PLAN` (its output is wanted as typed), has comments among its
/// options, or is malformed. Boa's own option lists ([`ExplainMode::options`],
/// as the history records them) give their mode back.
pub fn typed_explain(statement: &str) -> Option<(ExplainMode, &str)> {
    let rest = strip_word(statement, "explain")?;
    let mut analyze = false;
    let rest = if let Some(list) = skip_trivia(rest).strip_prefix('(') {
        let (options, after) = list.split_once(')')?;
        // Boa's own options (a plan replayed from the history): its mode,
        // so Explain Analyze stays rolled back.
        let normalized = options.split_whitespace().collect::<Vec<_>>().join(" ");
        if let Some(mode) = [ExplainMode::Plan, ExplainMode::Analyze]
            .into_iter()
            .find(|m| normalized.eq_ignore_ascii_case(m.options()))
        {
            return Some((mode, skip_trivia(after)));
        }
        // Options read word by word, so only plain ones: a comment or quotes
        // among them could change what they say (`ANALYZE /* … */ FALSE`,
        // `ANALYZE "false"`), and such an EXPLAIN runs as typed.
        if options.contains("--") || options.contains("/*") || options.contains(['\'', '"']) {
            return None;
        }
        for option in options.split(',') {
            let mut words = option.split_whitespace();
            let name = words.next()?.to_ascii_lowercase();
            let value = words.next().map(str::to_ascii_lowercase);
            if words.next().is_some() {
                return None;
            }
            // Postgres's boolean spellings (`defGetBoolean`); any other value
            // is left for the server to judge.
            let on = || match value.as_deref() {
                None | Some("true" | "on" | "1") => Some(true),
                Some("false" | "off" | "0") => Some(false),
                Some(_) => None,
            };
            match name.as_str() {
                "analyze" | "analyse" => analyze = on()?,
                "format" => return None,
                "generic_plan" if on()? => return None,
                _ => {}
            }
        }
        after
    } else {
        let mut rest = rest;
        loop {
            if let Some(r) = strip_word(rest, "analyze").or_else(|| strip_word(rest, "analyse")) {
                analyze = true;
                rest = r;
            } else if let Some(r) = strip_word(rest, "verbose") {
                rest = r;
            } else {
                break rest;
            }
        }
    };
    let mode = if analyze {
        ExplainMode::Analyze
    } else {
        ExplainMode::Plan
    };
    Some((mode, skip_trivia(rest)))
}

/// The plan mode for running `sql` (one statement) with ⌘↵: `Some` when it
/// is a typed EXPLAIN that [`typed_explain`] accepts, of a statement EXPLAIN
/// takes, so the console shows the plan viewer instead of text rows.
pub fn typed_plan(sql: &str) -> Option<ExplainMode> {
    let statements = split_statements(sql);
    let [one] = statements.as_slice() else {
        return None;
    };
    let (mode, inner) = typed_explain(one.span().text(sql))?;
    EXPLAINABLE
        .contains(&leading_keyword(inner).as_str())
        .then_some(mode)
}

/// `s` without leading whitespace and comments.
fn skip_trivia(mut s: &str) -> &str {
    loop {
        s = s.trim_start();
        if let Some(rest) = s.strip_prefix("--") {
            s = rest.split_once('\n').map_or("", |(_, r)| r);
        } else if let Some(rest) = s.strip_prefix("/*") {
            s = rest.split_once("*/").map_or("", |(_, r)| r);
        } else {
            return s;
        }
    }
}

/// What follows the keyword `word` (any case) at the start of `s`, after
/// whitespace and comments; `None` when `s` doesn't start with it.
fn strip_word<'a>(s: &'a str, word: &str) -> Option<&'a str> {
    let s = skip_trivia(s);
    let head = s.get(..word.len())?;
    let rest = &s[word.len()..];
    let whole = !rest.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_');
    (head.eq_ignore_ascii_case(word) && whole).then_some(rest)
}

/// The EXPLAIN statement for `sql` (one statement; a trailing `;` and the
/// comments around it are dropped). Err: why it can't be explained, for the
/// user.
pub fn explain_sql(sql: &str, mode: ExplainMode) -> Result<String, String> {
    let statements = split_statements(sql);
    let statement = match statements.as_slice() {
        [] => return Err("Nothing to explain".into()),
        [one] => one.span().text(sql),
        _ => {
            return Err(
                "Explain one statement at a time: put the caret in it, or select only it".into(),
            );
        }
    };
    // A typed EXPLAIN is unwrapped: the mode asked for decides the options.
    let statement = if leading_keyword(statement) == "explain" {
        typed_explain(statement).map(|(_, inner)| inner).ok_or(
            "This EXPLAIN sets its own FORMAT or GENERIC_PLAN: run it with ⌘↵ to see its \
             output as typed",
        )?
    } else {
        statement
    };
    let kw = leading_keyword(statement);
    if !EXPLAINABLE.contains(&kw.as_str()) {
        let what = if kw.is_empty() {
            "this statement".to_owned()
        } else {
            kw.to_ascii_uppercase()
        };
        return Err(format!(
            "EXPLAIN works on SELECT, INSERT, UPDATE, DELETE, MERGE, VALUES, EXECUTE and \
             CREATE TABLE … AS, not {what}"
        ));
    }
    Ok(format!("EXPLAIN ({}) {statement}", mode.options()))
}

/// What `Backend::explain` returns.
#[derive(Debug, Clone)]
pub struct Explained {
    pub mode: ExplainMode,
    /// The statement explained (as the user wrote it).
    pub sql: String,
    /// The server's JSON, as it came.
    pub json: String,
    pub plan: Plan,
    /// Round trip, ms.
    pub ms: u64,
    /// Transaction state the session is left in.
    pub tx: TxState,
    /// EXPLAIN ANALYZE ran inside a transaction (or savepoint) that was
    /// rolled back: its changes were undone.
    pub rolled_back: bool,
}

/// Buffer usage (blocks), from BUFFERS.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Buffers {
    pub shared_hit: u64,
    pub shared_read: u64,
    pub shared_dirtied: u64,
    pub shared_written: u64,
    pub local_hit: u64,
    pub local_read: u64,
    pub local_dirtied: u64,
    pub local_written: u64,
    pub temp_read: u64,
    pub temp_written: u64,
}

const BUFFER_KEYS: &[&str] = &[
    "Shared Hit Blocks",
    "Shared Read Blocks",
    "Shared Dirtied Blocks",
    "Shared Written Blocks",
    "Local Hit Blocks",
    "Local Read Blocks",
    "Local Dirtied Blocks",
    "Local Written Blocks",
    "Temp Read Blocks",
    "Temp Written Blocks",
];

impl Buffers {
    fn from_map(m: &IndexMap<String, Value>) -> Self {
        let n = |k: &str| m.get(k).and_then(Value::as_f64).unwrap_or(0.).max(0.) as u64;
        Self {
            shared_hit: n("Shared Hit Blocks"),
            shared_read: n("Shared Read Blocks"),
            shared_dirtied: n("Shared Dirtied Blocks"),
            shared_written: n("Shared Written Blocks"),
            local_hit: n("Local Hit Blocks"),
            local_read: n("Local Read Blocks"),
            local_dirtied: n("Local Dirtied Blocks"),
            local_written: n("Local Written Blocks"),
            temp_read: n("Temp Read Blocks"),
            temp_written: n("Temp Written Blocks"),
        }
    }

    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// Blocks read from or written to anywhere (hit + read + dirtied + written).
    pub fn total(&self) -> u64 {
        self.shared_hit
            + self.shared_read
            + self.shared_dirtied
            + self.shared_written
            + self.local_hit
            + self.local_read
            + self.local_dirtied
            + self.local_written
            + self.temp_read
            + self.temp_written
    }

    /// psql's `shared hit=1674 read=3, temp read=1 written=2`; None when all zero.
    pub fn text(&self) -> Option<String> {
        fn part(name: &str, fields: &[(&str, u64)]) -> Option<String> {
            let set: Vec<String> = fields
                .iter()
                .filter(|(_, v)| *v > 0)
                .map(|(k, v)| format!("{k}={v}"))
                .collect();
            (!set.is_empty()).then(|| format!("{name} {}", set.join(" ")))
        }
        let parts: Vec<String> = [
            part(
                "shared",
                &[
                    ("hit", self.shared_hit),
                    ("read", self.shared_read),
                    ("dirtied", self.shared_dirtied),
                    ("written", self.shared_written),
                ],
            ),
            part(
                "local",
                &[
                    ("hit", self.local_hit),
                    ("read", self.local_read),
                    ("dirtied", self.local_dirtied),
                    ("written", self.local_written),
                ],
            ),
            part(
                "temp",
                &[("read", self.temp_read), ("written", self.temp_written)],
            ),
        ]
        .into_iter()
        .flatten()
        .collect();
        (!parts.is_empty()).then(|| parts.join(", "))
    }
}

/// What ANALYZE measured for a node (times are per loop, as the server gives them).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Actual {
    pub startup_ms: f64,
    pub total_ms: f64,
    /// Rows per loop (fractional from Postgres 18 on).
    pub rows: f64,
    pub loops: f64,
}

/// How expensive a node is relative to the whole plan (its own share of
/// the time, or of the cost without ANALYZE).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Heat {
    /// Under 5 %.
    Cool,
    /// 5 % – 20 %.
    Warm,
    /// 20 % – 50 %.
    Hot,
    /// 50 % or more.
    Hottest,
}

impl Heat {
    pub fn of(share: f64) -> Self {
        if share >= 0.5 {
            Self::Hottest
        } else if share >= 0.2 {
            Self::Hot
        } else if share >= 0.05 {
            Self::Warm
        } else {
            Self::Cool
        }
    }
}

/// One node of the plan.
#[derive(Debug, Clone, PartialEq)]
pub struct PlanNode {
    /// Index in [`Plan::nodes`] (pre-order; the root is 0).
    pub id: usize,
    pub parent: Option<usize>,
    pub depth: usize,
    pub children: Vec<usize>,
    /// The server's `Node Type` (`Seq Scan`, `Aggregate`, …).
    pub node_type: String,
    /// What psql calls it: `HashAggregate`, `Hash Left Join`,
    /// `Index Scan using orders_pkey on public.orders o`, …
    pub title: String,
    /// psql's name for the operation alone (`HashAggregate`, `Index Scan`).
    pub operation: String,
    /// `schema.relation` (or the function / CTE) it reads, if any.
    pub relation: Option<String>,
    pub alias: Option<String>,
    pub index: Option<String>,
    /// `SubPlan 1`, `InitPlan 2`, `CTE t`: how the parent uses it, when not
    /// as a plain input.
    pub subplan: Option<String>,
    /// `Outer` / `Inner` / `SubPlan` / `InitPlan` / `Member`…
    pub parent_relationship: Option<String>,
    pub startup_cost: f64,
    pub total_cost: f64,
    pub plan_rows: f64,
    pub plan_width: f64,
    /// None without ANALYZE, or when the node never ran.
    pub actual: Option<Actual>,
    /// ANALYZE ran, but this node didn't (`loops=0`).
    pub never_executed: bool,
    pub buffers: Buffers,
    /// Every other property, formatted, in the server's order (psql's
    /// detail lines: `Output`, `Filter`, `Hash Cond`, …).
    pub details: Vec<(String, String)>,
    /// Its own time (ms, all loops): its time minus its children's.
    pub self_ms: Option<f64>,
    /// Its own cost: its total cost minus its children's.
    pub self_cost: f64,
}

impl PlanNode {
    /// Time spent in it and below, all loops (ms).
    pub fn inclusive_ms(&self) -> Option<f64> {
        self.actual.map(|a| a.total_ms * a.loops)
    }

    /// How far the row estimate was off: (factor ≥ 1, true when the planner
    /// guessed too few rows). None without ANALYZE.
    pub fn misestimate(&self) -> Option<(f64, bool)> {
        let a = self.actual?;
        let (actual, planned) = (a.rows, self.plan_rows);
        if actual == planned {
            return Some((1., false));
        }
        let under = actual > planned;
        let (hi, lo) = if under {
            (actual, planned)
        } else {
            (planned, actual)
        };
        // Rows per loop can be fractional (Postgres 18): 0.01 against 1 is
        // 100× off. None at all against a positive estimate counts as 1 row.
        let lo = if lo > 0. { lo } else { hi.min(1.) };
        Some((hi / lo, under))
    }

    /// A detail by name (`Filter`, `Output`, …).
    pub fn detail(&self, key: &str) -> Option<&str> {
        self.details
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }
}

/// A trigger's time (ANALYZE of a write).
#[derive(Debug, Clone, PartialEq)]
pub struct TriggerTime {
    pub name: String,
    pub relation: Option<String>,
    pub time_ms: f64,
    pub calls: f64,
}

/// A parsed plan.
#[derive(Debug, Clone, PartialEq)]
pub struct Plan {
    /// Pre-order; the root is `nodes[0]`.
    pub nodes: Vec<PlanNode>,
    /// It has ANALYZE's measurements.
    pub analyzed: bool,
    pub planning_ms: Option<f64>,
    pub execution_ms: Option<f64>,
    /// Planner settings that differ from the defaults (SETTINGS).
    pub settings: Vec<(String, String)>,
    pub triggers: Vec<TriggerTime>,
    /// Buffers used while planning (ANALYZE with BUFFERS, Postgres 13+).
    pub planning_buffers: Buffers,
    /// JIT summary lines (`Functions: 4`, `Timing: …`), if JIT ran.
    pub jit: Vec<(String, String)>,
    /// [`Self::total_ms`], worked out once.
    time_total: Option<f64>,
    /// The sum of the nodes' own costs, worked out once.
    cost_total: f64,
}

#[derive(Deserialize)]
struct RawNode {
    #[serde(rename = "Plans", default)]
    plans: Vec<RawNode>,
    #[serde(flatten)]
    rest: IndexMap<String, Value>,
}

#[derive(Deserialize)]
struct RawExplain {
    #[serde(rename = "Plan")]
    plan: RawNode,
    #[serde(rename = "Planning Time")]
    planning_time: Option<f64>,
    #[serde(rename = "Execution Time")]
    execution_time: Option<f64>,
    #[serde(rename = "Settings", default)]
    settings: IndexMap<String, Value>,
    #[serde(rename = "Triggers", default)]
    triggers: Vec<IndexMap<String, Value>>,
    #[serde(rename = "Planning", default)]
    planning: IndexMap<String, Value>,
    #[serde(rename = "JIT", default)]
    jit: IndexMap<String, Value>,
}

/// Properties shown in the node line or the summary fields, not as details.
const CONSUMED: &[&str] = &[
    "Node Type",
    "Parallel Aware",
    "Async Capable",
    "Relation Name",
    "Schema",
    "Alias",
    "Index Name",
    "Startup Cost",
    "Total Cost",
    "Plan Rows",
    "Plan Width",
    "Actual Startup Time",
    "Actual Total Time",
    "Actual Rows",
    "Actual Loops",
    "Parent Relationship",
    "Subplan Name",
    "Join Type",
    "Strategy",
    "Partial Mode",
    "Operation",
    "Scan Direction",
    "CTE Name",
    "Function Name",
    "Command",
];

/// A JSON value as a detail line shows it.
fn format_value(v: &Value) -> String {
    match v {
        Value::Null => "NULL".into(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.to_string(),
        Value::String(s) => s.clone(),
        Value::Array(items) => items
            .iter()
            .map(format_value)
            .collect::<Vec<_>>()
            .join(", "),
        Value::Object(m) => m
            .iter()
            .map(|(k, v)| format!("{k}: {}", format_value(v)))
            .collect::<Vec<_>>()
            .join(", "),
    }
}

fn text_of(m: &IndexMap<String, Value>, key: &str) -> Option<String> {
    m.get(key).and_then(Value::as_str).map(str::to_owned)
}

fn num_of(m: &IndexMap<String, Value>, key: &str) -> Option<f64> {
    m.get(key).and_then(Value::as_f64)
}

/// psql's name for the node's operation (explain.c `ExplainNode`).
fn operation_name(m: &IndexMap<String, Value>) -> String {
    let node_type = text_of(m, "Node Type").unwrap_or_else(|| "?".into());
    let strategy = text_of(m, "Strategy");
    let mut name = match node_type.as_str() {
        "Aggregate" => {
            let base = match strategy.as_deref() {
                Some("Sorted") => "GroupAggregate",
                Some("Hashed") => "HashAggregate",
                Some("Mixed") => "MixedAggregate",
                _ => "Aggregate",
            };
            match text_of(m, "Partial Mode").as_deref() {
                Some("Partial") => format!("Partial {base}"),
                Some("Finalize") => format!("Finalize {base}"),
                _ => base.to_owned(),
            }
        }
        "SetOp" => {
            let base = if strategy.as_deref() == Some("Hashed") {
                "HashSetOp"
            } else {
                "SetOp"
            };
            match text_of(m, "Command") {
                Some(c) => format!("{base} {c}"),
                None => base.to_owned(),
            }
        }
        "ModifyTable" => text_of(m, "Operation").unwrap_or(node_type.clone()),
        "Nested Loop" | "Merge Join" | "Hash Join" => match text_of(m, "Join Type").as_deref() {
            None | Some("Inner") => node_type.clone(),
            Some(jt) if node_type == "Nested Loop" => format!("Nested Loop {jt} Join"),
            Some(jt) => format!("{} {jt} Join", node_type.trim_end_matches(" Join")),
        },
        _ => node_type.clone(),
    };
    if matches!(node_type.as_str(), "Index Scan" | "Index Only Scan")
        && text_of(m, "Scan Direction").as_deref() == Some("Backward")
    {
        name.push_str(" Backward");
    }
    if m.get("Async Capable").and_then(Value::as_bool) == Some(true) {
        name = format!("Async {name}");
    }
    if m.get("Parallel Aware").and_then(Value::as_bool) == Some(true) {
        name = format!("Parallel {name}");
    }
    name
}

/// Deepest JSON nesting [`Plan::parse`] reads (half as many plan levels).
const MAX_JSON_DEPTH: usize = 8_000;
/// Stack for reading plans deeper than serde_json's default limit.
const DEEP_PARSE_STACK: usize = 256 << 20;

/// How deep `[` / `{` nest in `json`, outside strings.
fn json_depth(json: &str) -> usize {
    let (mut depth, mut max, mut in_string, mut escaped) = (0usize, 0usize, false, false);
    for b in json.bytes() {
        if in_string {
            match b {
                _ if escaped => escaped = false,
                b'\\' => escaped = true,
                b'"' => in_string = false,
                _ => {}
            }
            continue;
        }
        match b {
            b'"' => in_string = true,
            b'[' | b'{' => {
                depth += 1;
                max = max.max(depth);
            }
            b']' | b'}' => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    max
}

/// The CTE an InitPlan node produces (`CTE x` → `x`).
fn cte_produced(node: &PlanNode) -> Option<&str> {
    if node.parent_relationship.as_deref() != Some("InitPlan") {
        return None;
    }
    node.subplan.as_deref()?.strip_prefix("CTE ")
}

impl Plan {
    /// Reads the server's `EXPLAIN (FORMAT JSON …)` output.
    pub fn parse(json: &str) -> Result<Self, String> {
        // serde_json stops at 128 levels of nesting, and each plan level
        // takes two (`Plans` array, node object): deeper plans are read
        // without that limit on a thread with room for the recursion.
        let depth = json_depth(json);
        if depth <= 120 {
            return Self::parse_unchecked(json, false);
        }
        if depth > MAX_JSON_DEPTH {
            return Err(format!(
                "the plan is nested more than {} levels deep",
                MAX_JSON_DEPTH / 2
            ));
        }
        std::thread::scope(|scope| {
            std::thread::Builder::new()
                .name("boa-plan-parse".into())
                .stack_size(DEEP_PARSE_STACK)
                .spawn_scoped(scope, || Self::parse_unchecked(json, true))
                .map_err(|e| format!("could not read the plan: {e}"))?
                .join()
                .map_err(|_| "could not read the plan".to_owned())?
        })
    }

    fn parse_unchecked(json: &str, unbounded: bool) -> Result<Self, String> {
        let bad = |e: serde_json::Error| format!("not an EXPLAIN JSON plan: {e}");
        let mut de = serde_json::Deserializer::from_str(json);
        if unbounded {
            de.disable_recursion_limit();
        }
        let raw = Vec::<RawExplain>::deserialize(&mut de).map_err(bad)?;
        de.end().map_err(bad)?;
        let Some(raw) = raw.into_iter().next() else {
            return Err("the plan is empty".into());
        };
        let mut nodes = Vec::new();
        let mut analyzed = false;
        Self::flatten(raw.plan, None, 0, &mut nodes, &mut analyzed);
        let mut plan = Plan {
            nodes,
            analyzed: analyzed || raw.execution_time.is_some(),
            planning_ms: raw.planning_time,
            execution_ms: raw.execution_time,
            settings: raw
                .settings
                .iter()
                .map(|(k, v)| (k.clone(), format_value(v)))
                .collect(),
            triggers: raw
                .triggers
                .iter()
                .map(|t| TriggerTime {
                    name: text_of(t, "Trigger Name").unwrap_or_default(),
                    relation: text_of(t, "Relation"),
                    time_ms: num_of(t, "Time").unwrap_or(0.),
                    calls: num_of(t, "Calls").unwrap_or(0.),
                })
                .collect(),
            planning_buffers: Buffers::from_map(&raw.planning),
            jit: raw
                .jit
                .iter()
                .map(|(k, v)| (k.clone(), format_value(v)))
                .collect(),
            time_total: None,
            cost_total: 0.,
        };
        plan.derive();
        Ok(plan)
    }

    fn flatten(
        raw: RawNode,
        parent: Option<usize>,
        depth: usize,
        nodes: &mut Vec<PlanNode>,
        analyzed: &mut bool,
    ) -> usize {
        let m = &raw.rest;
        let id = nodes.len();
        let loops = num_of(m, "Actual Loops");
        if loops.is_some() {
            *analyzed = true;
        }
        let actual = match (loops, num_of(m, "Actual Total Time")) {
            (Some(loops), total) if loops > 0. => Some(Actual {
                startup_ms: num_of(m, "Actual Startup Time").unwrap_or(0.),
                total_ms: total.unwrap_or(0.),
                rows: num_of(m, "Actual Rows").unwrap_or(0.),
                loops,
            }),
            _ => None,
        };
        let never_executed = loops == Some(0.);
        let relation = text_of(m, "Relation Name").map(|r| match text_of(m, "Schema") {
            Some(s) => format!("{s}.{r}"),
            None => r,
        });
        let target = relation
            .clone()
            .or_else(|| {
                text_of(m, "Function Name").map(|f| match text_of(m, "Schema") {
                    Some(s) => format!("{s}.{f}"),
                    None => f,
                })
            })
            .or_else(|| text_of(m, "CTE Name"));
        let alias = text_of(m, "Alias");
        let index = text_of(m, "Index Name");
        let operation = operation_name(m);
        let node_type = text_of(m, "Node Type").unwrap_or_else(|| "?".into());
        let mut title = operation.clone();
        if node_type == "Bitmap Index Scan" {
            if let Some(ix) = &index {
                title.push_str(&format!(" on {ix}"));
            }
        } else {
            if let Some(ix) = &index {
                title.push_str(&format!(" using {ix}"));
            }
            // Relation Name is the bare name; psql shows the alias only when it differs.
            let bare = text_of(m, "Relation Name")
                .or_else(|| text_of(m, "Function Name"))
                .or_else(|| text_of(m, "CTE Name"));
            match (&target, &alias) {
                (Some(t), Some(a)) if bare.as_deref() != Some(a.as_str()) => {
                    title.push_str(&format!(" on {t} {a}"));
                }
                (Some(t), _) => title.push_str(&format!(" on {t}")),
                (None, Some(a)) => title.push_str(&format!(" on {a}")),
                (None, None) => {}
            }
        }
        let parent_relationship = text_of(m, "Parent Relationship");
        let subplan = text_of(m, "Subplan Name");
        let details = m
            .iter()
            .filter(|(k, _)| !CONSUMED.contains(&k.as_str()) && !BUFFER_KEYS.contains(&k.as_str()))
            // psql leaves out what is false / zero by default.
            .filter(|(k, v)| !(k.as_str() == "Inner Unique" && v.as_bool() == Some(false)))
            .map(|(k, v)| (k.clone(), format_value(v)))
            .collect();
        nodes.push(PlanNode {
            id,
            parent,
            depth,
            children: Vec::new(),
            node_type,
            title,
            operation,
            relation: target,
            alias,
            index,
            subplan,
            parent_relationship,
            startup_cost: num_of(m, "Startup Cost").unwrap_or(0.),
            total_cost: num_of(m, "Total Cost").unwrap_or(0.),
            plan_rows: num_of(m, "Plan Rows").unwrap_or(0.),
            plan_width: num_of(m, "Plan Width").unwrap_or(0.),
            actual,
            never_executed,
            buffers: Buffers::from_map(m),
            details,
            self_ms: None,
            self_cost: 0.,
        });
        for child in raw.plans {
            let c = Self::flatten(child, Some(id), depth + 1, nodes, analyzed);
            nodes[id].children.push(c);
        }
        id
    }

    /// Own time and cost of every node, and the plan's totals.
    ///
    /// A CTE's producer (an InitPlan `CTE x`) runs inside the `CTE Scan on
    /// x` that reads it, so its time counts there: not under the node the
    /// InitPlan hangs from (that one has it through the scan already), and
    /// it comes off the scan's own time (shared out in plan order when
    /// several scans read it).
    fn derive(&mut self) {
        let mut cte_left: HashMap<String, f64> = self
            .nodes
            .iter()
            .filter_map(|n| Some((cte_produced(n)?.to_owned(), n.inclusive_ms()?)))
            .collect();
        for id in 0..self.nodes.len() {
            let node = &self.nodes[id];
            let children = &node.children;
            let child_cost: f64 = children.iter().map(|&c| self.nodes[c].total_cost).sum();
            let self_cost = (node.total_cost - child_cost).max(0.);
            let producer = (node.node_type == "CTE Scan")
                .then_some(node.relation.as_deref())
                .flatten()
                .and_then(|name| cte_left.get_mut(name));
            let self_ms = node.inclusive_ms().map(|incl| {
                let below: f64 = children
                    .iter()
                    .map(|&c| &self.nodes[c])
                    .filter(|c| cte_produced(c).is_none())
                    .filter_map(PlanNode::inclusive_ms)
                    .sum();
                let mut own = (incl - below).clamp(0., incl);
                if let Some(left) = producer {
                    let taken = left.min(own);
                    *left -= taken;
                    own -= taken;
                }
                own
            });
            let node = &mut self.nodes[id];
            node.self_cost = self_cost;
            node.self_ms = if self.analyzed {
                Some(self_ms.unwrap_or(0.))
            } else {
                None
            };
        }
        self.cost_total = self.nodes.iter().map(|n| n.self_cost).sum();
        self.time_total = self.analyzed.then(|| {
            let root = self.root().inclusive_ms().unwrap_or(0.);
            let sum: f64 = self.nodes.iter().filter_map(|n| n.self_ms).sum();
            root.max(sum).max(f64::MIN_POSITIVE)
        });
    }

    pub fn root(&self) -> &PlanNode {
        &self.nodes[0]
    }

    /// The whole run's time (ms): the root's time, else the execution time.
    pub fn total_ms(&self) -> Option<f64> {
        self.time_total
    }

    /// The node's own share of the plan: of the time with ANALYZE, else of
    /// the cost (0 … 1).
    pub fn share(&self, id: usize) -> f64 {
        let Some(node) = self.nodes.get(id) else {
            return 0.;
        };
        let share = match (self.time_total, node.self_ms) {
            (Some(total), Some(own)) => own / total,
            _ if self.cost_total > 0. => node.self_cost / self.cost_total,
            _ => 0.,
        };
        share.clamp(0., 1.)
    }

    pub fn heat(&self, id: usize) -> Heat {
        Heat::of(self.share(id))
    }

    /// The most expensive node (selected first in the viewer). One pass:
    /// the totals are worked out once.
    pub fn hottest(&self) -> usize {
        (0..self.nodes.len())
            .max_by(|&a, &b| self.share(a).total_cmp(&self.share(b)).then(b.cmp(&a)))
            .unwrap_or(0)
    }

    /// The nodes shown when the ones in `collapsed` hide their children,
    /// in pre-order.
    pub fn visible(&self, collapsed: &std::collections::HashSet<usize>) -> Vec<usize> {
        let mut out = Vec::with_capacity(self.nodes.len());
        let mut stack = vec![0];
        while let Some(id) = stack.pop() {
            if id >= self.nodes.len() {
                continue;
            }
            out.push(id);
            if !collapsed.contains(&id) {
                stack.extend(self.nodes[id].children.iter().rev());
            }
        }
        out
    }

    /// `(cost=… rows=… width=…) (actual time=… rows=… loops=…)` of a node line.
    pub fn node_measures(&self, node: &PlanNode) -> String {
        let mut s = format!(
            "(cost={:.2}..{:.2} rows={} width={})",
            node.startup_cost,
            node.total_cost,
            fmt_rows(node.plan_rows),
            fmt_rows(node.plan_width)
        );
        if let Some(a) = node.actual {
            s.push_str(&format!(
                " (actual time={:.3}..{:.3} rows={} loops={})",
                a.startup_ms,
                a.total_ms,
                fmt_rows(a.rows),
                fmt_rows(a.loops)
            ));
        } else if node.never_executed {
            s.push_str(" (never executed)");
        }
        s
    }

    /// The plan as psql's text format shows it (see the module docs).
    pub fn to_text(&self) -> String {
        let mut out = String::new();
        self.node_text(0, &mut out);
        if !self.settings.is_empty() {
            let set: Vec<String> = self
                .settings
                .iter()
                .map(|(k, v)| format!("{k} = '{v}'"))
                .collect();
            out.push_str(&format!("Settings: {}\n", set.join(", ")));
        }
        if let Some(b) = self.planning_buffers.text() {
            out.push_str(&format!("Planning:\n  Buffers: {b}\n"));
        }
        if let Some(ms) = self.planning_ms {
            out.push_str(&format!("Planning Time: {ms:.3} ms\n"));
        }
        for t in &self.triggers {
            let on = t
                .relation
                .as_ref()
                .map(|r| format!(" on {r}"))
                .unwrap_or_default();
            out.push_str(&format!(
                "Trigger {}{on}: time={:.3} calls={}\n",
                t.name,
                t.time_ms,
                fmt_rows(t.calls)
            ));
        }
        if !self.jit.is_empty() {
            out.push_str("JIT:\n");
            for (k, v) in &self.jit {
                out.push_str(&format!("  {k}: {v}\n"));
            }
        }
        if let Some(ms) = self.execution_ms {
            out.push_str(&format!("Execution Time: {ms:.3} ms\n"));
        }
        out
    }

    fn node_text(&self, id: usize, out: &mut String) {
        let node = &self.nodes[id];
        let d = node.depth;
        // psql: the root at column 0, children's arrows 6 columns per level
        // in (the first level at 2), their details 2 columns past the arrow
        // line's text start minus the arrow.
        let detail_pad = " ".repeat(6 * d + 2);
        if d == 0 {
            out.push_str(&format!("{}  {}\n", node.title, self.node_measures(node)));
        } else {
            let arrow_pad = " ".repeat(6 * d - 4);
            if let Some(name) = &node.subplan {
                out.push_str(&format!("{arrow_pad}{name}\n"));
            }
            out.push_str(&format!(
                "{arrow_pad}->  {}  {}\n",
                node.title,
                self.node_measures(node)
            ));
        }
        for (k, v) in &node.details {
            out.push_str(&format!("{detail_pad}{k}: {v}\n"));
        }
        if let Some(b) = node.buffers.text() {
            out.push_str(&format!("{detail_pad}Buffers: {b}\n"));
        }
        for &c in &node.children {
            self.node_text(c, out);
        }
    }
}

/// Rows / loops / widths: whole numbers without decimals, fractions with two.
pub fn fmt_rows(n: f64) -> String {
    if n.fract() == 0. && n.abs() < 1e15 {
        format!("{}", n as i64)
    } else {
        format!("{n:.2}")
    }
}

/// A duration for the viewer: `0.012 ms`, `6.86 ms`, `1,234 ms`, `12.3 s`.
pub fn fmt_ms(ms: f64) -> String {
    if ms >= 10_000. {
        format!("{:.1} s", ms / 1000.)
    } else if ms >= 1000. {
        format!("{} ms", group_thousands(ms.round() as u64))
    } else if ms >= 10. {
        format!("{ms:.1} ms")
    } else if ms >= 1. {
        format!("{ms:.2} ms")
    } else {
        format!("{ms:.3} ms")
    }
}

/// `1234567` → `1,234,567`.
pub fn group_thousands(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// Rows for the viewer: `25,000`, `0.50`.
pub fn fmt_count(n: f64) -> String {
    if n.fract() == 0. && (0. ..1e15).contains(&n) {
        group_thousands(n as u64)
    } else {
        format!("{n:.2}")
    }
}
