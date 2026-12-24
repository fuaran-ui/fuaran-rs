//! Dataframe transform evaluation — the compute substrate behind the Living
//! Sheet and the Pattern Bank's computed metric. Pins the cross-host semantics
//! (null propagation, int↔float coercion, group/sort stability,
//! round-half-away, division-by-zero) and confirms the output table survives a
//! canonical-codec round-trip byte-for-byte (the §11.1 parity contract).

use fuaran_rs::transform::{
    EvalEnv, EvalError, Table, eval_error_string, eval_pipeline, eval_pipeline_in_env,
    pipeline_params,
};
use fuaran_rs::wire::{
    Agg, AggFn, BinOp, CaseArm, Cell, ColExpr, ColPair, ColumnType, DataColumn, DataSource,
    JoinKind, ScalarFn, SchemaEntry, SortDir, SortKey, TransformStep, decode_node, encode_node,
};

fn schema(entries: &[(&str, ColumnType)]) -> Vec<SchemaEntry> {
    entries
        .iter()
        .map(|(n, t)| SchemaEntry::new((*n).to_string(), *t))
        .collect()
}

fn column(name: &str, ty: ColumnType, cells: Vec<Cell>) -> DataColumn {
    DataColumn {
        name: name.to_string(),
        column_type: ty,
        cells,
    }
}

fn col(name: &str) -> ColExpr {
    ColExpr::Col {
        name: name.to_string(),
    }
}

fn lit(cell: Cell) -> ColExpr {
    ColExpr::Lit { cell }
}

// A small orders table: region, amount (some null), units.
fn orders() -> Table {
    Table {
        schema: schema(&[
            ("region", ColumnType::Str),
            ("amount", ColumnType::Float),
            ("units", ColumnType::Int),
        ]),
        columns: vec![
            column(
                "region",
                ColumnType::Str,
                vec![
                    Cell::Str("EU".into()),
                    Cell::Str("US".into()),
                    Cell::Str("EU".into()),
                    Cell::Str("US".into()),
                ],
            ),
            column(
                "amount",
                ColumnType::Float,
                vec![
                    Cell::Float(100.0),
                    Cell::Float(250.0),
                    Cell::Null,
                    Cell::Float(50.0),
                ],
            ),
            column(
                "units",
                ColumnType::Int,
                vec![Cell::Int(2), Cell::Int(5), Cell::Int(1), Cell::Int(1)],
            ),
        ],
    }
}

fn col_named<'a>(t: &'a Table, name: &str) -> &'a DataColumn {
    t.columns.iter().find(|c| c.name == name).expect("column")
}

#[test]
fn filter_then_derive_computes_a_metric() {
    // The Pattern Bank mechanic: filter to a subset, derive a computed column.
    let pipeline = vec![
        TransformStep::Filter {
            pred: ColExpr::Binary {
                op: BinOp::Gt,
                left: Box::new(col("units")),
                right: Box::new(lit(Cell::Int(1))),
            },
        },
        TransformStep::Derive {
            name: "per_unit".into(),
            expr: ColExpr::Binary {
                op: BinOp::Div,
                left: Box::new(col("amount")),
                right: Box::new(col("units")),
            },
        },
    ];
    let out = eval_pipeline(&pipeline, &orders()).expect("evaluates");
    // Rows with units>1: EU/100/2 and US/250/5 → per_unit 50.0 and 50.0.
    let per_unit = col_named(&out, "per_unit");
    assert_eq!(per_unit.column_type, ColumnType::Float);
    assert_eq!(per_unit.cells, vec![Cell::Float(50.0), Cell::Float(50.0)]);
}

#[test]
fn division_by_zero_is_null_not_a_panic() {
    let input = Table {
        schema: schema(&[("n", ColumnType::Int), ("d", ColumnType::Int)]),
        columns: vec![
            column("n", ColumnType::Int, vec![Cell::Int(10)]),
            column("d", ColumnType::Int, vec![Cell::Int(0)]),
        ],
    };
    let pipeline = vec![TransformStep::Derive {
        name: "q".into(),
        expr: ColExpr::Binary {
            op: BinOp::Div,
            left: Box::new(col("n")),
            right: Box::new(col("d")),
        },
    }];
    let out = eval_pipeline(&pipeline, &input).unwrap();
    assert_eq!(col_named(&out, "q").cells, vec![Cell::Null]);
}

#[test]
fn group_by_aggregates_with_null_skipping() {
    // Living Sheet roll-up: sum/mean/count per region, nulls skipped.
    let pipeline = vec![TransformStep::GroupBy {
        keys: vec!["region".into()],
        aggs: vec![
            Agg {
                name: "total".into(),
                func: AggFn::Sum,
                of: "amount".into(),
            },
            Agg {
                name: "n".into(),
                func: AggFn::Count,
                of: "amount".into(),
            },
        ],
    }];
    let out = eval_pipeline(&pipeline, &orders()).unwrap();
    // First-appearance group order: EU then US.
    assert_eq!(
        col_named(&out, "region").cells,
        vec![Cell::Str("EU".into()), Cell::Str("US".into())]
    );
    // EU amount = 100 + null → 100.0 (float, since amount is float); count of
    // present = 1. US = 250 + 50 = 300.0, count 2.
    assert_eq!(
        col_named(&out, "total").cells,
        vec![Cell::Float(100.0), Cell::Float(300.0)]
    );
    assert_eq!(col_named(&out, "total").column_type, ColumnType::Float);
    assert_eq!(col_named(&out, "n").cells, vec![Cell::Int(1), Cell::Int(2)]);
}

/// A standard deviation over very small values, and over values whose squares
/// overflow, answers the reference's figure (fuaran-core#623) on every path that
/// computes one: a group, a pivot and a decimal column. No window function is a
/// standard deviation; the rolling mean over the same small values is held
/// beside them.
#[test]
fn a_standard_deviation_answers_small_values() {
    let table = |ty: ColumnType, cells: Vec<Cell>| Table {
        schema: schema(&[("k", ColumnType::Str), ("y", ty)]),
        columns: vec![
            column(
                "k",
                ColumnType::Str,
                ["a", "a", "b", "b", "c", "c"][..cells.len()]
                    .iter()
                    .map(|k| Cell::Str((*k).into()))
                    .collect(),
            ),
            column("y", ty, cells),
        ],
    };
    let floats = |xs: &[f64]| xs.iter().map(|x| Cell::Float(*x)).collect::<Vec<_>>();
    let small = table(
        ColumnType::Float,
        floats(&[1e-200, 3e-200, 2e-310, 6e-310, 1e200, -1e200]),
    );
    let zeros = format!("0.{}", "0".repeat(199));
    let decimals = table(
        ColumnType::Decimal,
        vec![
            Cell::Decimal(format!("{zeros}1")),
            Cell::Decimal(format!("{zeros}3")),
        ],
    );
    let group = TransformStep::GroupBy {
        keys: vec!["k".into()],
        aggs: vec![Agg {
            name: "sd".into(),
            func: AggFn::Stddev,
            of: "y".into(),
        }],
    };
    let pivot = TransformStep::Pivot {
        index: vec![],
        on: "k".into(),
        values: "y".into(),
        agg: AggFn::Stddev,
    };
    let window = TransformStep::Window {
        partition_by: vec!["k".into()],
        order_by: vec![],
        func: fuaran_rs::wire::WindowFn::RollingMean,
        of: "y".into(),
        alias: "m".into(),
    };
    let eval = |step: &TransformStep, input: &Table| {
        eval_pipeline(std::slice::from_ref(step), input).unwrap()
    };

    let grouped = eval(&group, &small);
    assert_eq!(
        col_named(&grouped, "sd").cells,
        floats(&[1e-200, 2e-310, 1e200])
    );
    let pivoted = eval(&pivot, &small);
    for (name, sd) in [("a", 1e-200), ("b", 2e-310), ("c", 1e200)] {
        assert_eq!(col_named(&pivoted, name).cells, floats(&[sd]), "{name}");
    }
    let grouped = eval(&group, &decimals);
    assert_eq!(col_named(&grouped, "sd").cells, floats(&[1e-200]));
    let windowed = eval(&window, &small);
    let means = &col_named(&windowed, "m").cells;
    assert_eq!(
        [means[1].clone(), means[3].clone()].to_vec(),
        floats(&[2e-200, 4e-310])
    );
}

/// Phase 2444: an integer result outside the int32 band is an `OverflowError`
/// naming the operation and the exact result; its in-band neighbours answer as
/// ints, and a null operand and a float beside an int are as they were.
#[test]
fn int_arithmetic_stays_inside_int32() {
    let expr = |op: &str, l: ColExpr, r: ColExpr| match op {
        "abs" => ColExpr::Apply {
            func: ScalarFn::Abs,
            args: vec![l],
        },
        "pow" => ColExpr::Apply {
            func: ScalarFn::Pow,
            args: vec![l, r],
        },
        _ => ColExpr::Binary {
            op: match op {
                "add" => BinOp::Add,
                "sub" => BinOp::Sub,
                _ => BinOp::Mul,
            },
            left: Box::new(l),
            right: Box::new(r),
        },
    };
    // One step over a column `a` of the value and a null.
    let over_a = |a: &Cell, step: TransformStep| {
        let ty = match a {
            Cell::Float(_) => ColumnType::Float,
            _ => ColumnType::Int,
        };
        let input = Table {
            schema: schema(&[("a", ty)]),
            columns: vec![column("a", ty, vec![a.clone(), Cell::Null])],
        };
        eval_pipeline(&[step], &input)
    };

    let mut wrong = Vec::new();
    for (op, a, b, exact) in [
        ("add", 2_147_483_647, 1, "2147483648"),
        ("add", -2_147_483_648, -1, "-2147483649"),
        ("sub", 2_147_483_647, -1, "2147483648"),
        ("sub", -2_147_483_648, 1, "-2147483649"),
        ("mul", -2_147_483_648, -1, "2147483648"),
        ("mul", -65_536, 32_769, "-2147549184"),
        ("mul", 2_147_483_647, 2_147_483_647, "4611686014132420609"),
        ("mul", 1 << 32, 1 << 32, "18446744073709551616"),
        ("pow", 2, 31, "2147483648"),
        ("pow", -1291, 3, "-2151685171"),
        ("pow", 94_906_267, 2, "9007199515875289"),
        ("abs", -2_147_483_648, 0, "2147483648"),
    ] {
        let want = EvalError::OverflowError {
            detail: format!("{op} overflowed int32: {exact}"),
        };
        let refused = expr(op, col("a"), lit(Cell::Int(b)));
        let derive = TransformStep::Derive {
            name: "o".into(),
            expr: refused.clone(),
        };
        let filter = TransformStep::Filter {
            pred: ColExpr::Binary {
                op: BinOp::Gt,
                left: Box::new(refused),
                right: Box::new(lit(Cell::Int(0))),
            },
        };
        for step in [derive, filter] {
            let got = over_a(&Cell::Int(a), step);
            if got != Err(want.clone()) {
                wrong.push(format!("{op}({a}, {b}): {got:?}"));
            }
        }
        assert_eq!(
            eval_error_string(&want),
            format!("overflow: {op} overflowed int32: {exact}")
        );
    }

    let (int, float) = (Cell::Int, Cell::Float);
    for (op, a, b, want) in [
        ("add", int(2_147_483_646), int(1), int(2_147_483_647)),
        ("add", int(-2_147_483_647), int(-1), int(-2_147_483_648)),
        ("sub", int(2_147_483_646), int(-1), int(2_147_483_647)),
        ("sub", int(-2_147_483_647), int(1), int(-2_147_483_648)),
        ("mul", int(65_536), int(32_767), int(2_147_418_112)),
        ("mul", int(65_536), int(-32_768), int(-2_147_483_648)),
        ("mul", int(2_147_483_647), int(-1), int(-2_147_483_647)),
        ("pow", int(-2), int(31), int(-2_147_483_648)),
        ("pow", int(1290), int(3), int(2_146_689_000)),
        ("pow", int(-1290), int(3), int(-2_146_689_000)),
        ("abs", int(-2_147_483_647), Cell::Null, int(2_147_483_647)),
        (
            "add",
            int(2_147_483_647),
            float(1.0),
            float(2_147_483_648.0),
        ),
        (
            "sub",
            int(-2_147_483_648),
            float(1.0),
            float(-2_147_483_649.0),
        ),
        ("mul", float(65_536.0), int(65_536), float(4_294_967_296.0)),
    ] {
        let step = TransformStep::Derive {
            name: "o".into(),
            expr: expr(op, col("a"), lit(b.clone())),
        };
        let got = over_a(&a, step).map(|t| col_named(&t, "o").clone());
        let ty = match want {
            Cell::Float(_) => ColumnType::Float,
            _ => ColumnType::Int,
        };
        if got != Ok(column("o", ty, vec![want, Cell::Null])) {
            wrong.push(format!("{op}({a:?}, {b:?}): {got:?}"));
        }
    }
    assert!(
        wrong.is_empty(),
        "{} wrong:\n{}",
        wrong.len(),
        wrong.join("\n")
    );
}

/// Phase 3265: an aggregate over finite values answers a finite figure or is
/// refused by name. A sum past the float range or the int32 band is an
/// `OverflowError`; a mean and a median past the range of their plain formula are
/// taken another way. Each figure is the reference's, by a group and by a pivot.
#[test]
fn an_aggregate_past_its_range_answers_or_is_refused() {
    use AggFn::{Mean, Median, Stddev, Sum};
    let mut wrong = Vec::new();
    // Compared by bits, every NaN one value.
    let same = |a: &Cell, b: &Cell| match (a, b) {
        (Cell::Float(x), Cell::Float(y)) => {
            x.to_bits() == y.to_bits() || (x.is_nan() && y.is_nan())
        }
        _ => a == b,
    };
    let aggregates = |func: AggFn, ty: ColumnType, cells: &[Cell]| {
        let input = Table {
            schema: schema(&[("k", ColumnType::Str), ("y", ty)]),
            columns: vec![
                column(
                    "k",
                    ColumnType::Str,
                    vec![Cell::Str("a".into()); cells.len()],
                ),
                column("y", ty, cells.to_vec()),
            ],
        };
        let group = TransformStep::GroupBy {
            keys: vec![],
            aggs: vec![Agg {
                name: "a".into(),
                func,
                of: "y".into(),
            }],
        };
        let pivot = TransformStep::Pivot {
            index: vec![],
            on: "k".into(),
            values: "y".into(),
            agg: func,
        };
        [group, pivot].map(|step| eval_pipeline(&[step], &input))
    };
    let floats = |xs: &[f64]| xs.iter().map(|x| Cell::Float(*x)).collect::<Vec<_>>();
    let ints = |xs: &[i64]| xs.iter().map(|x| Cell::Int(*x)).collect::<Vec<_>>();
    // Twenty values of the greatest magnitude, whose deviation rounds past the range.
    let deviates: Vec<f64> = "++++-++---+---+---++"
        .chars()
        .map(|sign| if sign == '+' { f64::MAX } else { f64::MIN })
        .collect();
    let (float, int) = (ColumnType::Float, ColumnType::Int);

    for (func, ty, cells, detail) in [
        (
            Sum,
            float,
            floats(&[1.7e308, 1.7e308]),
            "sum overflowed the float range",
        ),
        (
            Sum,
            float,
            floats(&[-1.7e308, -1.7e308]),
            "sum overflowed the float range",
        ),
        // A float total has no second form: one that left the range on the way is refused.
        (
            Sum,
            float,
            floats(&[1.7e308, 1.7e308, -1.7e308]),
            "sum overflowed the float range",
        ),
        (
            Stddev,
            float,
            floats(&deviates),
            "stddev overflowed the float range",
        ),
        (
            Sum,
            int,
            ints(&[2_147_483_647, 1]),
            "sum overflowed int32: 2147483648",
        ),
        (
            Sum,
            int,
            vec![Cell::Int(-2_147_483_648), Cell::Null, Cell::Int(-1)],
            "sum overflowed int32: -2147483649",
        ),
    ] {
        let want = Err(EvalError::OverflowError {
            detail: detail.into(),
        });
        for got in aggregates(func, ty, &cells) {
            if got != want {
                wrong.push(format!("{func:?} over {cells:?}: {got:?}"));
            }
        }
    }

    let (inf, nan) = (f64::INFINITY, f64::NAN);
    let large = vec![Cell::Decimal(format!("17{}", "0".repeat(307))); 2];
    let answer = Cell::Float;
    for (func, ty, cells, want) in [
        (Mean, float, floats(&[1.7e308, 1.7e308]), answer(1.7e308)),
        (Mean, float, floats(&[f64::MAX; 3]), answer(f64::MAX)),
        (Median, float, floats(&[1.7e308, 1.7e308]), answer(1.7e308)),
        (
            Median,
            float,
            floats(&[-1.7e308, -1.0, -1.7e308, -1.7e308]),
            answer(-1.7e308),
        ),
        (Mean, ColumnType::Decimal, large.clone(), answer(1.7e308)),
        (Median, ColumnType::Decimal, large, answer(1.7e308)),
        (
            Sum,
            int,
            ints(&[2_147_483_646, 1]),
            Cell::Int(2_147_483_647),
        ),
        (
            Sum,
            int,
            ints(&[-2_147_483_647, -1]),
            Cell::Int(-2_147_483_648),
        ),
        (
            Sum,
            int,
            ints(&[2_147_483_647, 1, -2]),
            Cell::Int(2_147_483_646),
        ),
        // Below here nothing overflows over finite values, and every answer is as it was.
        (Sum, float, floats(&[inf, 1.7e308, 1.7e308]), answer(inf)),
        (Sum, float, floats(&[1.7e308, 1.7e308, -inf]), answer(nan)),
        (Sum, float, floats(&[nan, 1.0]), answer(nan)),
        (Mean, float, floats(&[-inf, 1.0]), answer(-inf)),
        (Mean, float, floats(&[inf, -inf]), answer(nan)),
        (Median, float, floats(&[1.7e308, inf]), answer(inf)),
        (Median, float, floats(&[1.0, nan]), answer(nan)),
        (Stddev, float, floats(&[1.0, inf]), answer(nan)),
        (
            Sum,
            float,
            floats(&[0.1, 0.2, 0.3]),
            answer(0.600_000_000_000_000_1),
        ),
        (
            Mean,
            float,
            floats(&[0.1, 0.2, 0.3]),
            answer(0.200_000_000_000_000_04),
        ),
        (
            Median,
            float,
            floats(&[0.1, 0.2]),
            answer(0.150_000_000_000_000_02),
        ),
        (
            Mean,
            int,
            ints(&[2_147_483_647, 2_147_483_647]),
            answer(2_147_483_647.0),
        ),
        (Sum, int, vec![Cell::Null], Cell::Null),
        (Sum, float, vec![Cell::Null], Cell::Null),
    ] {
        for got in aggregates(func, ty, &cells) {
            let ok = got
                .as_ref()
                .is_ok_and(|t| matches!(&t.columns[0].cells[..], [c] if same(c, &want)));
            if !ok {
                wrong.push(format!("{func:?} over {cells:?}: {got:?}"));
            }
        }
    }
    assert!(
        wrong.is_empty(),
        "{} wrong:\n{}",
        wrong.len(),
        wrong.join("\n")
    );
}

#[test]
fn sort_is_stable_and_puts_nulls_last() {
    let pipeline = vec![TransformStep::Sort {
        by: vec![SortKey {
            col: "amount".into(),
            dir: SortDir::Asc,
        }],
    }];
    let out = eval_pipeline(&pipeline, &orders()).unwrap();
    // Ascending amount: 50, 100, 250, then the null row last.
    assert_eq!(
        col_named(&out, "amount").cells,
        vec![
            Cell::Float(50.0),
            Cell::Float(100.0),
            Cell::Float(250.0),
            Cell::Null
        ]
    );
    // The null row is the EU/units=1 row, preserved by stability.
    assert_eq!(
        col_named(&out, "region").cells.last(),
        Some(&Cell::Str("EU".into()))
    );
}

#[test]
fn round_derives_half_away_from_zero() {
    let input = Table {
        schema: schema(&[("x", ColumnType::Float)]),
        columns: vec![column(
            "x",
            ColumnType::Float,
            vec![Cell::Float(2.5), Cell::Float(-2.5), Cell::Float(1.4)],
        )],
    };
    let pipeline = vec![TransformStep::Derive {
        name: "r".into(),
        expr: ColExpr::Apply {
            func: fuaran_rs::wire::ScalarFn::Round,
            args: vec![col("x")],
        },
    }];
    let out = eval_pipeline(&pipeline, &input).unwrap();
    // Half away from zero: 2.5→3, -2.5→-3, 1.4→1 (not banker's rounding).
    assert_eq!(
        col_named(&out, "r").cells,
        vec![Cell::Float(3.0), Cell::Float(-3.0), Cell::Float(1.0)]
    );
}

#[test]
fn a_param_binds_a_filter_threshold() {
    // The Pattern Bank chip mechanic: a filter threshold supplied as a param.
    let pipeline = vec![TransformStep::Filter {
        pred: ColExpr::Binary {
            op: BinOp::Ge,
            left: Box::new(col("amount")),
            right: Box::new(ColExpr::Param {
                name: "floor".into(),
            }),
        },
    }];
    assert_eq!(pipeline_params(&pipeline), vec!["floor".to_string()]);

    let mut env = EvalEnv::new();
    env.insert("floor".into(), Cell::Float(200.0));
    let out = eval_pipeline_in_env(&env, &pipeline, &orders()).unwrap();
    // amount >= 200 → only the US/250 row (null compares false, drops out).
    assert_eq!(col_named(&out, "amount").cells, vec![Cell::Float(250.0)]);

    // An unbound param is a typed error, not a panic.
    let err = eval_pipeline(&pipeline, &orders()).unwrap_err();
    assert!(matches!(err, EvalError::UnboundParam { .. }));
}

#[test]
fn case_expression_buckets_rows() {
    let pipeline = vec![TransformStep::Derive {
        name: "tier".into(),
        expr: ColExpr::Case {
            cases: vec![CaseArm {
                when: ColExpr::Binary {
                    op: BinOp::Ge,
                    left: Box::new(col("units")),
                    right: Box::new(lit(Cell::Int(5))),
                },
                then: lit(Cell::Str("bulk".into())),
            }],
            else_expr: Box::new(lit(Cell::Str("retail".into()))),
        },
    }];
    let out = eval_pipeline(&pipeline, &orders()).unwrap();
    assert_eq!(
        col_named(&out, "tier").cells,
        vec![
            Cell::Str("retail".into()),
            Cell::Str("bulk".into()),
            Cell::Str("retail".into()),
            Cell::Str("retail".into()),
        ]
    );
}

#[test]
fn project_renames_and_selects() {
    let pipeline = vec![TransformStep::Project {
        cols: vec![
            ColPair {
                a: "region".into(),
                b: "r".into(),
            },
            ColPair {
                a: "units".into(),
                b: "qty".into(),
            },
        ],
    }];
    let out = eval_pipeline(&pipeline, &orders()).unwrap();
    assert_eq!(
        out.schema
            .iter()
            .map(|e| e.name.as_str())
            .collect::<Vec<_>>(),
        vec!["r", "qty"]
    );
    assert_eq!(col_named(&out, "qty").cells.len(), 4);
}

#[test]
fn window_row_number_partitions_by_region() {
    let pipeline = vec![TransformStep::Window {
        partition_by: vec!["region".into()],
        order_by: vec![SortKey {
            col: "units".into(),
            dir: SortDir::Asc,
        }],
        func: fuaran_rs::wire::WindowFn::RowNumber,
        of: "units".into(),
        alias: "rn".into(),
    }];
    let out = eval_pipeline(&pipeline, &orders()).unwrap();
    // Per-region ordinal by ascending units, reassembled in original row order:
    //   EU rows (units 2,1) → 2,1 ; US rows (units 5,1) → 2,1.
    assert_eq!(
        col_named(&out, "rn").cells,
        vec![Cell::Int(2), Cell::Int(2), Cell::Int(1), Cell::Int(1)]
    );
    assert_eq!(col_named(&out, "rn").column_type, ColumnType::Int);
}

#[test]
fn join_matches_on_a_key() {
    let rates = DataSource::Embedded {
        schema: schema(&[("region", ColumnType::Str), ("fx", ColumnType::Float)]),
        columns: vec![
            column(
                "region",
                ColumnType::Str,
                vec![Cell::Str("EU".into()), Cell::Str("US".into())],
            ),
            column(
                "fx",
                ColumnType::Float,
                vec![Cell::Float(1.1), Cell::Float(1.0)],
            ),
        ],
    };
    let pipeline = vec![TransformStep::Join {
        source: rates,
        on: vec![ColPair {
            a: "region".into(),
            b: "region".into(),
        }],
        how: JoinKind::Inner,
    }];
    let out = eval_pipeline(&pipeline, &orders()).unwrap();
    // The colliding right key is suffixed `_right`; fx joins per region.
    assert!(out.schema.iter().any(|e| e.name == "region_right"));
    assert_eq!(col_named(&out, "fx").cells.len(), 4);
}

#[test]
fn output_survives_a_canonical_codec_round_trip() {
    // The §11.1 parity contract: the evaluated table, embedded back into a
    // DataSource and carried on a Grid node, re-encodes byte-identically —
    // so a peer host reading the wire sees exactly these rows.
    let pipeline = vec![TransformStep::GroupBy {
        keys: vec!["region".into()],
        aggs: vec![Agg {
            name: "total".into(),
            func: AggFn::Sum,
            of: "amount".into(),
        }],
    }];
    let out = eval_pipeline(&pipeline, &orders()).unwrap();

    // Wrap the result table as an Embedded source inside a minimal Grid node and
    // round-trip it through the canonical codec.
    let node_json = grid_with_embedded(&out);
    let node = decode_node(&node_json).expect("decodes");
    let reencoded = encode_node(&node);
    let node2 = decode_node(&reencoded).expect("re-decodes");
    assert_eq!(
        encode_node(&node2),
        reencoded,
        "canonical round-trip stable"
    );
}

// Build a Visualisation/DataGrid node whose source is the evaluated table
// embedded verbatim — the shape the Living Sheet emits back onto the wire (the
// per-column `validity`/`values` form, per the grid-transform fixture).
fn grid_with_embedded(t: &Table) -> String {
    let schema_json: Vec<String> = t
        .schema
        .iter()
        .map(|e| {
            format!(
                r#"{{"name":{:?},"type":{:?}}}"#,
                e.name,
                type_wire(e.column_type)
            )
        })
        .collect();
    let cols_json: Vec<String> = t
        .columns
        .iter()
        .map(|c| format!("{:?}:{}", c.name, column_json(&c.cells)))
        .collect();
    format!(
        concat!(
            r#"{{"id":"sheet","kind":{{"$type":"DataGrid","columns":[],"editable":false,"#,
            r#""rowKey":"<closure>","source":{{"$type":"Transform","pipeline":[],"#,
            r#""source":{{"columns":{{{}}},"schema":[{}]}}}}}}}}"#
        ),
        cols_json.join(","),
        schema_json.join(",")
    )
}

fn type_wire(t: ColumnType) -> &'static str {
    match t {
        ColumnType::Int => "int",
        ColumnType::Float => "float",
        ColumnType::Bool => "bool",
        ColumnType::Str => "string",
        ColumnType::Date => "date",
        ColumnType::Timestamp => "timestamp",
        ColumnType::Decimal => "decimal",
        ColumnType::TimestampMs => "timestamp_ms",
        ColumnType::TimestampUs => "timestamp_us",
        ColumnType::TimestampNs => "timestamp_ns",
    }
}

// A column as `{validity:[bool...],values:[raw...]}` — a Null cell is
// `validity=false` with a type-appropriate placeholder value.
fn column_json(cells: &[Cell]) -> String {
    let mut validity = Vec::new();
    let mut values = Vec::new();
    for c in cells {
        match c {
            Cell::Null => {
                validity.push("false".to_string());
                values.push("0".to_string());
            }
            Cell::Int(v) => {
                validity.push("true".to_string());
                values.push(v.to_string());
            }
            Cell::Float(v) => {
                validity.push("true".to_string());
                values.push(format!("{v}"));
            }
            Cell::Bool(b) => {
                validity.push("true".to_string());
                values.push(b.to_string());
            }
            Cell::Str(s) | Cell::Date(s) | Cell::Timestamp(s) | Cell::Decimal(s) => {
                validity.push("true".to_string());
                values.push(format!("{s:?}"));
            }
        }
    }
    format!(
        r#"{{"validity":[{}],"values":[{}]}}"#,
        validity.join(","),
        values.join(",")
    )
}
