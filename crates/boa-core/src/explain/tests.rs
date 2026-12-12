//! Plans captured from `boa_dev` (Postgres 17) with the options
//! [`ExplainMode::options`] sends; see `fixtures/`.

use std::collections::HashSet;

use super::*;

const PLAIN_JOIN: &str = include_str!("fixtures/plain_join.json");
const ANALYZE_JOIN: &str = include_str!("fixtures/analyze_join.json");
const ANALYZE_INDEX: &str = include_str!("fixtures/analyze_index.json");
const ANALYZE_CTE: &str = include_str!("fixtures/analyze_cte.json");
const ANALYZE_SUBPLAN: &str = include_str!("fixtures/analyze_subplan.json");
const ANALYZE_UPDATE: &str = include_str!("fixtures/analyze_update.json");

fn titles(plan: &Plan) -> Vec<(usize, &str)> {
    plan.nodes
        .iter()
        .map(|n| (n.depth, n.title.as_str()))
        .collect()
}

#[test]
fn wraps_one_statement() {
    assert_eq!(
        explain_sql("select 1;", ExplainMode::Plan).unwrap(),
        "EXPLAIN (FORMAT JSON, VERBOSE, COSTS, SETTINGS) select 1"
    );
    assert_eq!(
        explain_sql(
            "  -- why\n  delete from t where id = 1 ; -- done\n",
            ExplainMode::Analyze
        )
        .unwrap(),
        "EXPLAIN (FORMAT JSON, VERBOSE, COSTS, SETTINGS, ANALYZE, BUFFERS, TIMING) \
         delete from t where id = 1"
    );
    assert!(explain_sql("(select 1) union (select 2)", ExplainMode::Plan).is_ok());
    assert!(explain_sql("with x as (select 1) select * from x", ExplainMode::Plan).is_ok());
}

#[test]
fn refuses_what_explain_cannot_take() {
    assert_eq!(
        explain_sql("  ;  ", ExplainMode::Plan).unwrap_err(),
        "Nothing to explain"
    );
    assert!(
        explain_sql("select 1; select 2", ExplainMode::Plan)
            .unwrap_err()
            .starts_with("Explain one statement at a time")
    );
    assert!(
        explain_sql("explain (format yaml) select 1", ExplainMode::Plan)
            .unwrap_err()
            .contains("sets its own FORMAT")
    );
    let err = explain_sql("explain analyze vacuum orders", ExplainMode::Plan).unwrap_err();
    assert!(err.ends_with("not VACUUM"), "{err}");
    let err = explain_sql("vacuum orders", ExplainMode::Analyze).unwrap_err();
    assert!(err.ends_with("not VACUUM"), "{err}");
    // A `;` inside a string is not a statement break.
    assert!(explain_sql("select ';'", ExplainMode::Plan).is_ok());
}

#[test]
fn a_typed_explain_is_unwrapped() {
    // The key pressed decides the options, whatever was typed.
    assert_eq!(
        explain_sql("EXPLAIN ANALYZE select 1;", ExplainMode::Plan).unwrap(),
        "EXPLAIN (FORMAT JSON, VERBOSE, COSTS, SETTINGS) select 1"
    );
    assert_eq!(
        explain_sql("explain (costs off) delete from t", ExplainMode::Analyze).unwrap(),
        "EXPLAIN (FORMAT JSON, VERBOSE, COSTS, SETTINGS, ANALYZE, BUFFERS, TIMING) delete from t"
    );
}

#[test]
fn typed_explains_are_read() {
    use ExplainMode::{Analyze, Plan};
    let cases = [
        ("explain select 1", Some((Plan, "select 1"))),
        ("EXPLAIN ANALYZE SELECT 1", Some((Analyze, "SELECT 1"))),
        (
            "explain analyse verbose select 1",
            Some((Analyze, "select 1")),
        ),
        ("explain verbose select 1", Some((Plan, "select 1"))),
        (
            "-- why\nexplain /* x */ analyze\n  select 1",
            Some((Analyze, "select 1")),
        ),
        (
            "explain (analyze, buffers) select 1",
            Some((Analyze, "select 1")),
        ),
        (
            "explain (ANALYZE true, TIMING off) select 1",
            Some((Analyze, "select 1")),
        ),
        ("explain (analyze off) select 1", Some((Plan, "select 1"))),
        ("explain (costs off) select 1", Some((Plan, "select 1"))),
        (
            "explain (generic_plan false) select $1",
            Some((Plan, "select $1")),
        ),
        ("explain (format json) select 1", None),
        ("explain (analyze, FORMAT text) select 1", None),
        ("explain (generic_plan) select $1", None),
        ("explain (analyze select 1", None),
        ("explainer", None),
        ("select 'explain'", None),
    ];
    for (sql, want) in cases {
        assert_eq!(typed_explain(sql), want, "{sql}");
    }
}

#[test]
fn run_shows_a_typed_explain_as_a_plan() {
    assert_eq!(
        typed_plan("explain analyze select 1;"),
        Some(ExplainMode::Analyze)
    );
    assert_eq!(typed_plan("  explain select 1  "), Some(ExplainMode::Plan));
    // Its own format, two statements, or no plan to show: rows as typed.
    assert_eq!(typed_plan("explain (format json) select 1"), None);
    assert_eq!(typed_plan("explain select 1; select 2"), None);
    assert_eq!(typed_plan("explain analyze vacuum t"), None);
    assert_eq!(typed_plan("select 1"), None);
}

#[test]
fn the_guard_sees_explain_analyze_of_a_write_as_running_it() {
    use crate::sql::guard::{RiskKind, destructive_risks};
    let sql = explain_sql("delete from orders", ExplainMode::Analyze).unwrap();
    let risks = destructive_risks(&sql);
    assert_eq!(risks.len(), 1);
    assert_eq!(risks[0].kind, RiskKind::NoWhere);
    // Plain EXPLAIN only plans.
    let sql = explain_sql("delete from orders", ExplainMode::Plan).unwrap();
    assert!(destructive_risks(&sql).is_empty());
}

#[test]
fn plain_plan_has_costs_but_no_times() {
    let plan = Plan::parse(PLAIN_JOIN).unwrap();
    assert!(!plan.analyzed);
    assert_eq!(plan.execution_ms, None);
    assert!(plan.planning_ms.is_none());
    assert_eq!(
        titles(&plan),
        [
            (0, "Limit"),
            (1, "Sort"),
            (2, "HashAggregate"),
            (3, "Hash Join"),
            (4, "Seq Scan on public.orders o"),
            (4, "Hash"),
            (5, "Seq Scan on public.customers c"),
        ]
    );
    for n in &plan.nodes {
        assert!(n.actual.is_none() && n.self_ms.is_none() && !n.never_executed);
    }
    assert_eq!(plan.total_ms(), None);
    // Without times the shares are of the cost: the orders scan dominates.
    let scan = &plan.nodes[4];
    assert_eq!(scan.total_cost, 2874.0);
    assert_eq!(scan.self_cost, 2874.0);
    assert_eq!(plan.hottest(), 4);
    assert_eq!(plan.heat(4), Heat::Hottest);
    let sum: f64 = (0..plan.nodes.len()).map(|i| plan.share(i)).sum();
    assert!((sum - 1.).abs() < 1e-9, "{sum}");
}

#[test]
fn analyzed_join_has_times_buffers_and_details() {
    let plan = Plan::parse(ANALYZE_JOIN).unwrap();
    assert!(plan.analyzed);
    assert_eq!(plan.planning_ms, Some(0.270));
    assert_eq!(plan.execution_ms, Some(6.859));
    assert!(plan.settings.is_empty());
    assert_eq!(plan.planning_buffers.shared_hit, 315);

    let root = plan.root();
    assert_eq!(root.title, "Limit");
    assert_eq!(root.children, [1]);
    let a = root.actual.unwrap();
    assert_eq!(
        (a.startup_ms, a.total_ms, a.rows, a.loops),
        (6.829, 6.831, 5., 1.)
    );
    assert_eq!(root.buffers.shared_hit, 1674);
    assert_eq!(
        root.detail("Output"),
        Some("c.country, (count(*)), (sum(o.total))")
    );

    let join = &plan.nodes[3];
    assert_eq!(join.title, "Hash Join");
    assert_eq!(join.children, [4, 5]);
    assert_eq!(join.detail("Hash Cond"), Some("(o.customer_id = c.id)"));
    assert_eq!(join.detail("Inner Unique"), Some("true"));
    assert_eq!(join.detail("Join Type"), None, "in the title");

    let scan = &plan.nodes[4];
    assert_eq!(scan.relation.as_deref(), Some("public.orders"));
    assert_eq!(scan.alias.as_deref(), Some("o"));
    assert_eq!(scan.parent_relationship.as_deref(), Some("Outer"));
    assert_eq!(scan.detail("Rows Removed by Filter"), Some("75000"));
    assert_eq!(scan.detail("Filter"), Some("(o.status = 'shipped'::text)"));
    // Est. 24,920 vs 25,000 rows: barely off, too few.
    let (factor, under) = scan.misestimate().unwrap();
    assert!(under && factor < 1.01, "{factor}");

    // Own time: the scan's 3.378 ms; the join's 5.216 − 3.378 − 0.360.
    assert!((scan.self_ms.unwrap() - 3.378).abs() < 1e-9);
    assert!((join.self_ms.unwrap() - (5.216 - 3.378 - 0.360)).abs() < 1e-9);
    // 3.378 of 6.831 ms.
    assert_eq!(plan.hottest(), 4);
    assert_eq!(plan.heat(4), Heat::Hot);
    assert_eq!(plan.heat(0), Heat::Cool);
    let sum: f64 = (0..plan.nodes.len()).map(|i| plan.share(i)).sum();
    assert!((sum - 1.).abs() < 1e-9, "{sum}");
}

#[test]
fn index_scans_name_their_index() {
    let plan = Plan::parse(ANALYZE_INDEX).unwrap();
    let ix: Vec<&PlanNode> = plan.nodes.iter().filter(|n| n.index.is_some()).collect();
    assert!(!ix.is_empty());
    for n in ix {
        let index = n.index.as_deref().unwrap();
        if n.node_type == "Bitmap Index Scan" {
            assert_eq!(n.title, format!("Bitmap Index Scan on {index}"));
        } else {
            assert!(
                n.title
                    .contains(&format!(" using {index} on public.orders")),
                "{}",
                n.title
            );
        }
    }
}

#[test]
fn loops_multiply_times_and_subplans_are_named() {
    let plan = Plan::parse(ANALYZE_SUBPLAN).unwrap();
    assert_eq!(
        plan.settings,
        [
            ("work_mem".to_owned(), "1MB".to_owned()),
            ("enable_hashjoin".to_owned(), "off".to_owned())
        ]
    );
    let sub = plan
        .nodes
        .iter()
        .find(|n| n.subplan.as_deref() == Some("SubPlan 1"))
        .unwrap();
    assert_eq!(sub.title, "Aggregate");
    assert_eq!(sub.parent_relationship.as_deref(), Some("SubPlan"));
    let a = sub.actual.unwrap();
    assert_eq!(a.loops, 19.);
    assert!((sub.inclusive_ms().unwrap() - 0.009 * 19.).abs() < 1e-9);
    let scan = &plan.nodes[sub.parent.unwrap()];
    assert_eq!(
        scan.title,
        "Index Scan using customers_pkey on public.customers c"
    );
    // The subplan's 19 loops are inside the index scan's time.
    assert!(scan.self_ms.unwrap() < scan.inclusive_ms().unwrap());
    let text = plan.to_text();
    assert!(
        text.contains("Settings: work_mem = '1MB', enable_hashjoin = 'off'\n"),
        "{text}"
    );
    assert!(text.contains("SubPlan 1\n"), "{text}");
}

#[test]
fn writes_show_the_operation_and_recursive_ctes_parse() {
    let plan = Plan::parse(ANALYZE_UPDATE).unwrap();
    assert_eq!(plan.root().title, "Update on public.orders");
    assert!(plan.root().buffers.shared_dirtied > 0);
    assert!(plan.triggers.is_empty());

    let plan = Plan::parse(ANALYZE_CTE).unwrap();
    assert!(plan.nodes.iter().any(|n| n.title == "Recursive Union"));
    assert!(
        plan.nodes
            .iter()
            .any(|n| n.title == "WorkTable Scan on t t_1"),
        "{:?}",
        titles(&plan)
    );
    assert!(plan.nodes.iter().any(|n| n.title == "CTE Scan on t"));
}

#[test]
fn text_follows_psql_layout() {
    let plan = Plan::parse(ANALYZE_JOIN).unwrap();
    let text = plan.to_text();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(
        lines[0],
        "Limit  (cost=3285.99..3286.00 rows=5 width=43) (actual time=6.829..6.831 rows=5 loops=1)"
    );
    assert_eq!(lines[1], "  Output: c.country, (count(*)), (sum(o.total))");
    assert_eq!(lines[2], "  Buffers: shared hit=1674");
    assert_eq!(
        lines[3],
        "  ->  Sort  (cost=3285.99..3286.00 rows=5 width=43) (actual time=6.829..6.830 rows=5 loops=1)"
    );
    assert_eq!(
        lines[4],
        "        Output: c.country, (count(*)), (sum(o.total))"
    );
    assert!(text.contains(
        "                    ->  Seq Scan on public.orders o  (cost=0.00..2874.00 rows=24920 width=10) \
         (actual time=0.006..3.378 rows=25000 loops=1)\n"
    ));
    assert!(text.contains("                          Rows Removed by Filter: 75000\n"));
    assert!(text.ends_with(
        "Planning:\n  Buffers: shared hit=315\nPlanning Time: 0.270 ms\nExecution Time: 6.859 ms\n"
    ));

    let plain = Plan::parse(PLAIN_JOIN).unwrap().to_text();
    assert!(plain.starts_with("Limit  (cost=3285.99..3286.00 rows=5 width=43)\n"));
    assert!(!plain.contains("actual") && !plain.contains("Execution Time"));
}

#[test]
fn collapsing_hides_subtrees() {
    let plan = Plan::parse(ANALYZE_JOIN).unwrap();
    assert_eq!(plan.visible(&HashSet::new()), [0, 1, 2, 3, 4, 5, 6]);
    assert_eq!(plan.visible(&HashSet::from([5])), [0, 1, 2, 3, 4, 5]);
    assert_eq!(plan.visible(&HashSet::from([3])), [0, 1, 2, 3]);
    assert_eq!(plan.visible(&HashSet::from([0])), [0]);
}

#[test]
fn never_executed_nodes_and_misestimates() {
    let json = r#"[{"Plan": {"Node Type": "Append", "Startup Cost": 0, "Total Cost": 10,
        "Plan Rows": 100, "Plan Width": 4, "Actual Startup Time": 0.01,
        "Actual Total Time": 1.5, "Actual Rows": 3, "Actual Loops": 1,
        "Plans": [
          {"Node Type": "Seq Scan", "Parent Relationship": "Member", "Relation Name": "a",
           "Alias": "a", "Startup Cost": 0, "Total Cost": 5, "Plan Rows": 1, "Plan Width": 4,
           "Actual Startup Time": 0.01, "Actual Total Time": 1.0, "Actual Rows": 3,
           "Actual Loops": 1},
          {"Node Type": "Seq Scan", "Parent Relationship": "Member", "Relation Name": "b",
           "Alias": "bb", "Startup Cost": 0, "Total Cost": 5, "Plan Rows": 99, "Plan Width": 4,
           "Actual Startup Time": 0, "Actual Total Time": 0, "Actual Rows": 0,
           "Actual Loops": 0}
        ]}, "Planning Time": 0.1, "Triggers": [
          {"Trigger Name": "audit", "Relation": "a", "Time": 0.25, "Calls": 3}
        ], "Execution Time": 1.6}]"#;
    let plan = Plan::parse(json).unwrap();
    assert_eq!(plan.nodes[1].title, "Seq Scan on a");
    assert_eq!(plan.nodes[2].title, "Seq Scan on b bb");
    let b = &plan.nodes[2];
    assert!(b.never_executed && b.actual.is_none());
    assert_eq!(b.self_ms, Some(0.));
    assert_eq!(b.misestimate(), None);
    // 100 planned, 3 returned: 33× too many.
    let (factor, under) = plan.nodes[0].misestimate().unwrap();
    assert!(!under && (factor - 100. / 3.).abs() < 1e-9);
    // 1 planned, 3 returned: 3× too few.
    assert_eq!(plan.nodes[1].misestimate(), Some((3., true)));
    assert_eq!(
        plan.triggers,
        [TriggerTime {
            name: "audit".into(),
            relation: Some("a".into()),
            time_ms: 0.25,
            calls: 3.
        }]
    );
    let text = plan.to_text();
    assert!(
        text.contains(
            "  ->  Seq Scan on b bb  (cost=0.00..5.00 rows=99 width=4) (never executed)\n"
        )
    );
    assert!(text.contains("Trigger audit on a: time=0.250 calls=3\n"));
}

#[test]
fn operation_names_follow_psql() {
    let node = |props: &str| {
        let json = format!(
            r#"[{{"Plan": {{{props}, "Startup Cost": 0, "Total Cost": 1, "Plan Rows": 1, "Plan Width": 1}}}}]"#
        );
        Plan::parse(&json).unwrap().nodes[0].title.clone()
    };
    assert_eq!(
        node(r#""Node Type": "Aggregate", "Strategy": "Sorted", "Partial Mode": "Finalize""#),
        "Finalize GroupAggregate"
    );
    assert_eq!(
        node(r#""Node Type": "Hash Join", "Join Type": "Left""#),
        "Hash Left Join"
    );
    assert_eq!(
        node(r#""Node Type": "Nested Loop", "Join Type": "Anti""#),
        "Nested Loop Anti Join"
    );
    assert_eq!(
        node(r#""Node Type": "Merge Join", "Join Type": "Full""#),
        "Merge Full Join"
    );
    assert_eq!(
        node(
            r#""Node Type": "Index Only Scan", "Scan Direction": "Backward", "Index Name": "ix", "Relation Name": "t", "Schema": "s", "Alias": "t""#
        ),
        "Index Only Scan Backward using ix on s.t"
    );
    assert_eq!(
        node(
            r#""Node Type": "Seq Scan", "Parallel Aware": true, "Relation Name": "t", "Alias": "t""#
        ),
        "Parallel Seq Scan on t"
    );
    assert_eq!(
        node(
            r#""Node Type": "Function Scan", "Function Name": "generate_series", "Schema": "pg_catalog", "Alias": "g""#
        ),
        "Function Scan on pg_catalog.generate_series g"
    );
    assert_eq!(
        node(r#""Node Type": "SetOp", "Strategy": "Hashed", "Command": "Except""#),
        "HashSetOp Except"
    );
}

#[test]
fn rejects_what_is_not_a_plan() {
    assert!(Plan::parse("[]").unwrap_err().contains("empty"));
    assert!(Plan::parse("Seq Scan on t").is_err());
    assert!(Plan::parse(r#"[{"Query": 1}]"#).is_err());
}

#[test]
fn formats_numbers_for_the_viewer() {
    assert_eq!(fmt_ms(0.0123), "0.012 ms");
    assert_eq!(fmt_ms(6.859), "6.86 ms");
    assert_eq!(fmt_ms(42.25), "42.2 ms");
    assert_eq!(fmt_ms(1234.4), "1,234 ms");
    assert_eq!(fmt_ms(12_345.), "12.3 s");
    assert_eq!(fmt_count(25000.), "25,000");
    assert_eq!(fmt_count(0.5), "0.50");
    assert_eq!(fmt_rows(24920.), "24920");
    assert_eq!(group_thousands(1_234_567), "1,234,567");
    assert_eq!(
        Buffers {
            shared_hit: 3,
            shared_read: 2,
            temp_written: 1,
            ..Buffers::default()
        }
        .text()
        .as_deref(),
        Some("shared hit=3 read=2, temp written=1")
    );
    assert_eq!(Buffers::default().text(), None);
}

/// A one-level JSON plan node with ANALYZE measurements, children inside.
fn node_json(kind: &str, plan_rows: f64, rows: f64, loops: f64, children: &str) -> String {
    format!(
        r#"{{"Node Type": "{kind}", "Startup Cost": 0.0, "Total Cost": 1.0,
            "Plan Rows": {plan_rows}, "Plan Width": 4, "Actual Startup Time": 0.0,
            "Actual Total Time": 0.01, "Actual Rows": {rows}, "Actual Loops": {loops},
            "Plans": [{children}]}}"#
    )
}

#[test]
fn fractional_rows_keep_their_misestimate() {
    let json = format!(
        r#"[{{"Plan": {}, "Execution Time": 1.0}}]"#,
        node_json("Seq Scan", 1., 0.01, 100., "")
    );
    let plan = Plan::parse(&json).unwrap();
    let (factor, under) = plan.root().misestimate().unwrap();
    assert!((factor - 100.).abs() < 1e-9 && !under, "{factor}");
    // No rows at all against an estimate of 1 is not a misestimate.
    let json = format!(
        r#"[{{"Plan": {}, "Execution Time": 1.0}}]"#,
        node_json("Seq Scan", 1., 0., 1., "")
    );
    let plan = Plan::parse(&json).unwrap();
    assert_eq!(plan.root().misestimate(), Some((1., false)));
}

#[test]
fn a_cte_producer_counts_in_the_scan_that_reads_it() {
    let plan = Plan::parse(ANALYZE_CTE).unwrap();
    let own = |title: &str| {
        let n = plan.nodes.iter().find(|n| n.title == title).unwrap();
        n.self_ms.unwrap()
    };
    // Aggregate 0.027 ms, Recursive Union (InitPlan CTE t) 0.017 ms with a
    // Result of 0.001 ms below, CTE Scan on t 0.023 ms (the union inside).
    assert!(
        (own("Aggregate") - 0.004).abs() < 1e-9,
        "{}",
        own("Aggregate")
    );
    assert!((own("CTE Scan on t") - 0.006).abs() < 1e-9);
    assert!((own("Recursive Union") - 0.016).abs() < 1e-9);
    assert_eq!(plan.nodes[plan.hottest()].title, "Recursive Union");
}

#[test]
fn deep_plans_are_read() {
    fn nested(levels: usize) -> String {
        let mut json = String::new();
        for _ in 0..levels {
            json = node_json("Nested Loop", 1., 1., 1., &json);
        }
        format!(r#"[{{"Plan": {json}, "Execution Time": 1.0}}]"#)
    }
    let plan = Plan::parse(&nested(1_000)).unwrap();
    assert_eq!(plan.nodes.len(), 1_000);
    assert_eq!(plan.nodes.last().unwrap().depth, 999);
    let err = Plan::parse(&nested(4_500)).unwrap_err();
    assert!(err.contains("nested more than"), "{err}");
}

#[test]
fn typed_options_with_comments_run_as_typed() {
    assert_eq!(
        typed_explain("EXPLAIN (ANALYZE /* planning only */ FALSE) SELECT pg_sleep(60)"),
        None
    );
    assert_eq!(
        typed_explain("explain (analyze -- x\n false) select 1"),
        None
    );
    // Quoted values (`"false"` is an identifier Postgres reads as false),
    // unknown spellings and extra words: left for the server, as typed.
    for sql in [
        r#"EXPLAIN (ANALYZE "false") SELECT pg_sleep(60)"#,
        "explain (analyze 'false') select 1",
        r#"explain ("analyze") select 1"#,
        "explain (analyze maybe) select 1",
        "explain (analyze false true) select 1",
        "explain (generic_plan maybe) select $1",
    ] {
        assert_eq!(typed_explain(sql), None, "{sql}");
    }
    assert_eq!(
        typed_explain("explain (ANALYZE OFF, costs off) select 1"),
        Some((ExplainMode::Plan, "select 1"))
    );
}

#[test]
fn a_plan_replayed_from_the_history_keeps_its_mode() {
    // The history records what was sent: running it again explains again
    // (Explain Analyze rolled back), it doesn't run as typed.
    for mode in [ExplainMode::Plan, ExplainMode::Analyze] {
        let sent = explain_sql("update t set a = 1 where id = 2", mode).unwrap();
        assert_eq!(typed_plan(&sent), Some(mode), "{sent}");
        assert_eq!(explain_sql(&sent, mode).unwrap(), sent);
    }
    assert_eq!(
        typed_explain("explain (format  json,verbose, costs,  settings) select 1"),
        None,
        "only Boa's own lists, as sent"
    );
}
