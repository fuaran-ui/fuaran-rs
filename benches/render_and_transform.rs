//! Phase 3058 — microbenchmarks over the four hot paths a later optimisation
//! must not move unmeasured: state seeding (`render::with_state_seeds`), the
//! server renderer (`render::render_to_html`), the structural tree diff
//! (`diff::diff`) and the Transform evaluator (`transform::eval_pipeline`:
//! filter, sort, a 2,000 x 2,000 join and a pivot).
//!
//! Dependency-light on purpose, like the crate: no harness crate, the standard
//! library's monotonic clock, and `std::hint::black_box` to keep each result
//! live. `cargo bench --bench render_and_transform` runs it under the bench
//! profile (the release profile: `opt-level = "s"`, LTO), and the readings are
//! recorded in `docs/PERF-BASELINE.md`.
//!
//! Every fixture is generated from integer arithmetic, with no clock and no
//! random source, so two runs measure the same work. Each leg's result is
//! checked BEFORE it is timed, against a figure computed independently of the
//! function under measurement (a row count, a sum, an element count), and every
//! timed iteration must reproduce the first iteration's checksum. A leg whose
//! work changed fails the run rather than reporting a figure for something else.
//!
//! Arguments (after cargo's own `--bench`): `--iterations N` (default 200) and
//! `--warmup N` (default 20). `--smoke` runs every leg's checks with one timed
//! iteration, for a quick proof that the fixtures still hold.

use std::hint::black_box;
use std::time::Instant;

use fuaran_rs::diff::diff;
use fuaran_rs::ops::apply;
use fuaran_rs::render::{BindingSources, render_to_html, with_state_seeds};
use fuaran_rs::transform::{Table, eval_pipeline};
use fuaran_rs::wire::{
    AggFn, BinOp, Cell, ColExpr, ColPair, ColumnType, DataColumn, DataSource, JoinKind, Node,
    SchemaEntry, SortDir, SortKey, TransformStep, TreeOp, decode_node, encode_node,
};

// ─── Fixtures: the render tree ──────────────────────────────────────────────

/// Cards in the render / seed / diff tree: a dense dashboard, 601 nodes.
const CARDS: usize = 200;

/// One card: a heading and a metric whose `State` binding declares a default,
/// so the tree carries one seed per card.
fn card(i: usize, label: &str) -> String {
    format!(
        r#"{{"id":"card-{i}","kind":{{"$type":"Box","children":[{{"id":"card-{i}-h","kind":{{"$type":"Heading","level":2,"text":{{"$type":"Literal","text":"Card {i}"}},"variant":"Standard"}}}},{{"id":"card-{i}-m","kind":{{"$type":"Metric","label":"{label}","value":{{"$type":"State","defaultValue":{seed},"key":"metric.{i}"}}}}}}],"layout":{{"$type":"Flex","direction":"Vertical","wrap":false}},"role":"Card"}}}}"#,
        seed = i * 3
    )
}

/// The dashboard: `cards` cards, every tenth one's metric label passed through
/// `relabel`, so the same generator yields a tree and its edited twin.
fn dashboard(cards: usize, relabel: fn(usize) -> String) -> Node {
    let children: Vec<String> = (0..cards)
        .map(|i| {
            let label = if i % 10 == 0 {
                relabel(i)
            } else {
                format!("Metric {i}")
            };
            card(i, &label)
        })
        .collect();
    let doc = format!(
        r#"{{"id":"root","kind":{{"$type":"Box","children":[{}],"layout":{{"$type":"Flex","direction":"Vertical","wrap":false}},"role":"Card"}}}}"#,
        children.join(",")
    );
    decode_node(&doc).expect("the generated dashboard decodes")
}

fn original_label(i: usize) -> String {
    format!("Metric {i}")
}

fn edited_label(i: usize) -> String {
    format!("Edited {i}")
}

// ─── Fixtures: the chart surface (Phase 3059) ───────────────────────────────

/// Charts on the chart surface: the `sites-24` shape, one Bar chart a site.
const CHARTS: usize = 24;

/// Rows each chart plots: a month a row, three numeric columns.
const CHART_ROWS: usize = 12;

/// One chart over static rows whose series it reads off the rows (an empty
/// `yFields`), the shape a Transform-fed site chart has, so the lowering and
/// the data table each derive the series.
fn chart(i: usize) -> String {
    let rows: Vec<String> = (0..CHART_ROWS)
        .map(|r| {
            format!(
                r#"{{"month":"2026-{m:02}","orders":{o},"returns":{t},"margin":{g}}}"#,
                m = r + 1,
                o = (i * 7 + r * 13) % 97,
                t = (i * 3 + r * 5) % 17,
                g = (i + r * 11) % 41
            )
        })
        .collect();
    format!(
        r#"{{"id":"chart-{i}","kind":{{"$type":"Chart","kind":"Bar","source":{{"$type":"Static","value":[{}]}},"stacked":false,"title":{{"$type":"Literal","text":"Site {i}"}},"xField":"month","yFields":[]}}}}"#,
        rows.join(",")
    )
}

/// The chart surface: `CHARTS` charts under one box.
fn chart_surface() -> Node {
    let children: Vec<String> = (0..CHARTS).map(chart).collect();
    let doc = format!(
        r#"{{"id":"root","kind":{{"$type":"Box","children":[{}],"layout":{{"$type":"Flex","direction":"Vertical","wrap":false}},"role":"Card"}}}}"#,
        children.join(",")
    );
    decode_node(&doc).expect("the generated chart surface decodes")
}

// ─── Fixtures: the Transform tables ─────────────────────────────────────────

/// Rows on each side of the join, and in every other table leg.
const ROWS: usize = 2_000;

const REGIONS: [&str; 4] = ["north", "south", "east", "west"];

/// The amount of row `i`: an integer in 0..100, exact as a float.
fn amount(i: usize) -> f64 {
    ((i * 37) % 100) as f64
}

/// The month of row `i`: one of twelve.
fn month(i: usize) -> String {
    format!("m{:02}", (i * 7) % 12)
}

fn column(name: &str, column_type: ColumnType, cells: Vec<Cell>) -> DataColumn {
    DataColumn {
        name: name.to_string(),
        column_type,
        cells,
    }
}

/// The left table: `key` (0..ROWS), `region`, `month`, `amount`.
fn orders() -> Table {
    let columns = vec![
        column(
            "key",
            ColumnType::Int,
            (0..ROWS).map(|i| Cell::Int(i as i64)).collect(),
        ),
        column(
            "region",
            ColumnType::Str,
            (0..ROWS)
                .map(|i| Cell::Str(REGIONS[i % 4].to_string()))
                .collect(),
        ),
        column(
            "month",
            ColumnType::Str,
            (0..ROWS).map(|i| Cell::Str(month(i))).collect(),
        ),
        column(
            "amount",
            ColumnType::Float,
            (0..ROWS).map(|i| Cell::Float(amount(i))).collect(),
        ),
    ];
    Table {
        schema: columns
            .iter()
            .map(|c| SchemaEntry::new(c.name.clone(), c.column_type))
            .collect(),
        columns,
    }
}

/// The right side of the join: every key exactly once, in a permuted order
/// (7919 is prime, so `i * 7919 mod ROWS` visits every residue), with a rate.
fn rates() -> DataSource {
    let keys: Vec<usize> = (0..ROWS).map(|i| (i * 7919) % ROWS).collect();
    let columns = vec![
        column(
            "key",
            ColumnType::Int,
            keys.iter().map(|&k| Cell::Int(k as i64)).collect(),
        ),
        column(
            "fx",
            ColumnType::Float,
            keys.iter().map(|&k| Cell::Float((k % 5) as f64)).collect(),
        ),
    ];
    DataSource::Embedded {
        schema: columns
            .iter()
            .map(|c| SchemaEntry::new(c.name.clone(), c.column_type))
            .collect(),
        columns,
    }
}

fn col(name: &str) -> ColExpr {
    ColExpr::Col {
        name: name.to_string(),
    }
}

fn cells<'a>(t: &'a Table, name: &str) -> &'a [Cell] {
    &t.columns
        .iter()
        .find(|c| c.name == name)
        .unwrap_or_else(|| panic!("no column {name}"))
        .cells
}

fn row_count(t: &Table) -> usize {
    t.columns.first().map_or(0, |c| c.cells.len())
}

fn float_sum(cs: &[Cell]) -> f64 {
    cs.iter()
        .map(|c| match c {
            Cell::Float(f) => *f,
            Cell::Int(n) => *n as f64,
            _ => 0.0,
        })
        .sum()
}

// ─── Checksums ──────────────────────────────────────────────────────────────

/// FNV-1a over bytes: a stable fingerprint of one iteration's output.
fn fnv1a(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |h, &b| {
        (h ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3)
    })
}

fn occurrences(haystack: &str, needle: &str) -> usize {
    haystack.matches(needle).count()
}

// ─── The legs ───────────────────────────────────────────────────────────────

/// One measured leg: its work returns a checksum of what it produced.
struct Leg {
    name: &'static str,
    run: Box<dyn Fn() -> u64>,
}

fn legs() -> Vec<Leg> {
    let tree = dashboard(CARDS, original_label);
    let edited = dashboard(CARDS, edited_label);
    let empty = BindingSources::default();

    // seeds: every card's metric declares a default, so every key is seeded.
    let seeded = with_state_seeds(&tree, &empty).into_owned();
    assert_eq!(seeded.state.len(), CARDS, "one seed per card");

    // render: one metric value per card, one node id per node.
    let html = render_to_html(&tree, &seeded);
    assert_eq!(occurrences(&html, "fuaran-metric-value"), CARDS);
    assert_eq!(
        occurrences(&html, "data-fuaran-node-id"),
        1 + 3 * CARDS,
        "every node of the tree is emitted"
    );

    // diff: localised to the tenth cards (a relabelled leaf metric is replaced
    // in place, a `RemoveNode` and an `InsertChild` under its own card), never
    // the whole root, and the script replays to the edited tree.
    let script = diff(&tree, &edited);
    assert_eq!(script.len(), 2 * (CARDS / 10), "two ops per edited metric");
    assert!(
        !script
            .iter()
            .any(|op| matches!(op, TreeOp::ReplaceRoot { .. })),
        "the diff localises"
    );
    let replayed = script.iter().fold(tree.clone(), |t, op| {
        apply(&t, op).expect("the diff's op applies").new_tree
    });
    assert_eq!(encode_node(&replayed), encode_node(&edited));

    // render_charts (Phase 3059): every chart lowers and offers its data table.
    let charts = chart_surface();
    let chart_sources = BindingSources::default();
    let chart_html = render_to_html(&charts, &chart_sources);
    assert_eq!(occurrences(&chart_html, "fuaran-chart-table-host"), CHARTS);
    assert_eq!(occurrences(&chart_html, "<svg"), CHARTS);

    let table = orders();

    // filter: amount >= 50, counted directly from the generator.
    let filter = vec![TransformStep::Filter {
        pred: ColExpr::Binary {
            op: BinOp::Ge,
            left: Box::new(col("amount")),
            right: Box::new(ColExpr::Lit {
                cell: Cell::Float(50.0),
            }),
        },
    }];
    let expected_kept = (0..ROWS).filter(|&i| amount(i) >= 50.0).count();
    let kept = eval_pipeline(&filter, &table).expect("filter evaluates");
    assert_eq!(row_count(&kept), expected_kept);

    // sort: amount descending, stable on key; the first row is the largest.
    let sort = vec![TransformStep::Sort {
        by: vec![
            SortKey {
                col: "amount".into(),
                dir: SortDir::Desc,
            },
            SortKey {
                col: "key".into(),
                dir: SortDir::Asc,
            },
        ],
    }];
    let sorted = eval_pipeline(&sort, &table).expect("sort evaluates");
    let amounts = cells(&sorted, "amount");
    assert_eq!(amounts.len(), ROWS);
    assert_eq!(amounts[0], Cell::Float(99.0));
    assert!(
        amounts
            .windows(2)
            .all(|w| float_sum(&w[..1]) >= float_sum(&w[1..])),
        "descending"
    );

    // join: 2,000 x 2,000 on a unique key, so exactly one match per left row.
    let join = vec![TransformStep::Join {
        source: rates(),
        on: vec![ColPair {
            a: "key".into(),
            b: "key".into(),
        }],
        how: JoinKind::Inner,
    }];
    let joined = eval_pipeline(&join, &table).expect("join evaluates");
    assert_eq!(row_count(&joined), ROWS);
    let expected_fx: f64 = (0..ROWS).map(|k| (k % 5) as f64).sum();
    assert_eq!(float_sum(cells(&joined, "fx")), expected_fx);

    // pivot: region x month, summing amount; the grand total is preserved.
    let pivot = vec![TransformStep::Pivot {
        index: vec!["region".into()],
        on: "month".into(),
        values: "amount".into(),
        agg: AggFn::Sum,
    }];
    let pivoted = eval_pipeline(&pivot, &table).expect("pivot evaluates");
    assert_eq!(row_count(&pivoted), REGIONS.len());
    let expected_total: f64 = (0..ROWS).map(amount).sum();
    let pivot_total: f64 = pivoted
        .columns
        .iter()
        .filter(|c| c.name != "region")
        .map(|c| float_sum(&c.cells))
        .sum();
    assert_eq!(pivot_total, expected_total, "the pivot keeps every amount");

    let tree_seeds = tree.clone();
    let tree_render = tree.clone();
    let (table_f, table_s, table_j, table_p) = (table.clone(), table.clone(), table.clone(), table);
    vec![
        Leg {
            name: "seeds.with_state_seeds",
            run: Box::new(move || {
                let s = with_state_seeds(&tree_seeds, &empty);
                s.state.len() as u64
            }),
        },
        Leg {
            name: "render.render_to_html",
            run: Box::new(move || fnv1a(render_to_html(&tree_render, &seeded).as_bytes())),
        },
        Leg {
            name: "render.charts_24",
            run: Box::new(move || fnv1a(render_to_html(&charts, &chart_sources).as_bytes())),
        },
        Leg {
            name: "diff.diff",
            run: Box::new(move || diff(&tree, &edited).len() as u64),
        },
        Leg {
            name: "transform.filter",
            run: Box::new(move || row_count(&eval_pipeline(&filter, &table_f).unwrap()) as u64),
        },
        Leg {
            name: "transform.sort",
            run: Box::new(move || {
                fnv1a(
                    format!(
                        "{:?}",
                        cells(&eval_pipeline(&sort, &table_s).unwrap(), "key")[0]
                    )
                    .as_bytes(),
                )
            }),
        },
        Leg {
            name: "transform.join_2k_x_2k",
            run: Box::new(move || row_count(&eval_pipeline(&join, &table_j).unwrap()) as u64),
        },
        Leg {
            name: "transform.pivot",
            run: Box::new(move || {
                let t = eval_pipeline(&pivot, &table_p).unwrap();
                (row_count(&t) * 1_000 + t.columns.len()) as u64
            }),
        },
    ]
}

// ─── The runner ─────────────────────────────────────────────────────────────

fn arg_value(args: &[String], name: &str, fallback: usize) -> usize {
    args.iter()
        .position(|a| a == name)
        .and_then(|i| args.get(i + 1))
        .and_then(|v| v.parse().ok())
        .unwrap_or(fallback)
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let smoke = args.iter().any(|a| a == "--smoke");
    let iterations = if smoke {
        1
    } else {
        arg_value(&args, "--iterations", 200).max(1)
    };
    let warmup = if smoke {
        0
    } else {
        arg_value(&args, "--warmup", 20)
    };

    println!("# fuaran-rs render_and_transform: {iterations} iterations, {warmup} warm-up");
    println!(
        "{:<28} {:>14} {:>14} {:>14}",
        "leg", "median_us", "min_us", "max_us"
    );
    for leg in legs() {
        let expected = (leg.run)();
        for _ in 0..warmup {
            black_box((leg.run)());
        }
        let mut samples = Vec::with_capacity(iterations);
        for _ in 0..iterations {
            let t0 = Instant::now();
            let checksum = black_box((leg.run)());
            samples.push(t0.elapsed().as_secs_f64() * 1e6);
            assert_eq!(
                checksum, expected,
                "{}: an iteration produced a different result",
                leg.name
            );
        }
        samples.sort_by(f64::total_cmp);
        let n = samples.len();
        let median = if n % 2 == 1 {
            samples[n / 2]
        } else {
            (samples[n / 2 - 1] + samples[n / 2]) / 2.0
        };
        println!(
            "{:<28} {:>14.1} {:>14.1} {:>14.1}",
            leg.name,
            median,
            samples[0],
            samples[n - 1]
        );
    }
}
