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
    Agg, AggFn, BinOp, Binding, CaseArm, Cell, ColExpr, ColPair, ColumnType, DataColumn,
    DataSource, JoinKind, NodeKind, Rounding, RoundingMode, RoundingScale, ScalarFn, SchemaEntry,
    SortDir, SortKey, TransformSource, TransformStep, WindowFn, decode_node, encode_node,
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

/// Cell equality by bits, every NaN one value.
fn same_bits(a: &Cell, b: &Cell) -> bool {
    match (a, b) {
        (Cell::Float(x), Cell::Float(y)) => {
            x.to_bits() == y.to_bits() || (x.is_nan() && y.is_nan())
        }
        _ => a == b,
    }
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

    // A decimal no float holds, and one that a float does.
    let past = format!("1{}", "0".repeat(400));
    let past_cells = vec![Cell::Decimal("1".into()), Cell::Decimal(past.clone())];
    let past_text =
        |func: &str| format!("the decimal {past} is past the float range, and {func} is a float");
    let (past_mean, past_median, past_stddev) =
        (past_text("mean"), past_text("median"), past_text("stddev"));

    for (func, ty, cells, detail) in [
        (Mean, ColumnType::Decimal, past_cells.clone(), &*past_mean),
        (
            Median,
            ColumnType::Decimal,
            past_cells.clone(),
            &past_median,
        ),
        (Stddev, ColumnType::Decimal, past_cells, &past_stddev),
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
                .is_ok_and(|t| matches!(&t.columns[0].cells[..], [c] if same_bits(c, &want)));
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

/// Phase 3266: a cast to int, float, date and timestamp answers, or is refused, as
/// the reference's is. A shared error vector says only that a pipeline is refused,
/// so the class and the text are pinned here, with the values the wire has no
/// number for.
#[test]
fn a_cast_answers_or_is_refused_as_the_reference_does() {
    let (zeros, nines, zeros4) = ("0".repeat(5000), "9".repeat(5000), "0".repeat(400));
    let text = |make: fn(String) -> Cell, s: &str| make(s.to_string());
    let type_error = |s: &str| EvalError::TypeError { detail: s.into() };
    let overflow = |s: &str| EvalError::OverflowError { detail: s.into() };
    let cast = |ty: ColumnType, cell: Cell| ColExpr::Cast {
        column_type: ty,
        expr: Box::new(lit(cell)),
    };
    let part = |part: &str, s: &str| ColExpr::Apply {
        func: ScalarFn::DatePart,
        args: vec![lit(Cell::Str(part.into())), lit(Cell::Str(s.into()))],
    };
    let input = Table {
        schema: schema(&[("k", ColumnType::Int)]),
        columns: vec![column("k", ColumnType::Int, vec![Cell::Int(1)])],
    };
    let derive = |expr: &ColExpr| {
        eval_pipeline(
            &[TransformStep::Derive {
                name: "o".into(),
                expr: expr.clone(),
            }],
            &input,
        )
    };
    let filter = |expr: &ColExpr| {
        let pred = ColExpr::IsNull {
            expr: Box::new(expr.clone()),
        };
        eval_pipeline(&[TransformStep::Filter { pred }], &input)
    };

    let mut refusals: Vec<(ColExpr, EvalError)> = [
        (
            ColumnType::Int,
            Cell::Float(f64::NAN),
            type_error("cannot cast a non-finite float to int"),
        ),
        (
            ColumnType::Int,
            Cell::Float(f64::INFINITY),
            type_error("cannot cast a non-finite float to int"),
        ),
        (
            ColumnType::Int,
            Cell::Float(f64::NEG_INFINITY),
            type_error("cannot cast a non-finite float to int"),
        ),
        (
            ColumnType::Int,
            Cell::Float(2_147_483_648.0),
            overflow("float→int cast out of int32 range: 2147483648"),
        ),
        // The bound is on the float, before it is truncated.
        (
            ColumnType::Int,
            Cell::Float(2_147_483_647.5),
            overflow("float→int cast out of int32 range: 2147483647.5"),
        ),
        (
            ColumnType::Int,
            Cell::Float(-2_147_483_648.5),
            overflow("float→int cast out of int32 range: -2147483648.5"),
        ),
        (
            ColumnType::Int,
            text(Cell::Decimal, "2147483648"),
            overflow("decimal→int cast out of int32 range: 2147483648"),
        ),
        (
            ColumnType::Int,
            text(Cell::Decimal, "-2147483649"),
            overflow("decimal→int cast out of int32 range: -2147483649"),
        ),
        (
            ColumnType::Date,
            text(Cell::Timestamp, "2026-12-25"),
            type_error("cannot cast '2026-12-25' to date: not a canonical instant"),
        ),
        // Below here is a cast the phase does not name, which is refused as it was.
        (
            ColumnType::Int,
            text(Cell::Date, "2026-12-25"),
            type_error("cannot cast to int"),
        ),
        (
            ColumnType::Float,
            Cell::Bool(true),
            type_error("cannot cast to float"),
        ),
        (
            ColumnType::Float,
            text(Cell::Decimal, &format!("1{zeros4}")),
            type_error(&format!(
                "cannot cast decimal '1{zeros4}' to float: outside the float range"
            )),
        ),
        (
            ColumnType::Bool,
            text(Cell::Str, "true"),
            type_error("cannot cast to bool"),
        ),
        (
            ColumnType::Date,
            Cell::Int(1),
            type_error("cannot cast to date"),
        ),
        (
            ColumnType::Timestamp,
            text(Cell::Date, "2026-12-25"),
            type_error("cannot cast to timestamp"),
        ),
        (
            ColumnType::TimestampMs,
            Cell::Int(1),
            type_error("cannot cast to timestamp"),
        ),
        (
            ColumnType::Decimal,
            text(Cell::Str, "1e3x"),
            type_error("cannot cast '1e3x' to decimal"),
        ),
        (
            ColumnType::Decimal,
            Cell::Float(f64::INFINITY),
            type_error("cannot cast a non-finite float to decimal"),
        ),
    ]
    .into_iter()
    .map(|(ty, cell, want)| (cast(ty, cell), want))
    .collect();
    for s in [
        "",
        "+",
        "5.0",
        "1e3",
        "1_000",
        "0x10",
        "5 5",
        "--5",
        "5\x00",
        "2147483648",
        "-2147483649",
        "\u{a0}5",
        "\u{2003}5",
        "\u{85}5",
        "\u{feff}5",
        "\u{665}",
        &nines,
        &format!("{zeros}x"),
    ] {
        refusals.push((
            cast(ColumnType::Int, Cell::Str(s.into())),
            type_error(&format!("cannot cast '{s}' to int")),
        ));
    }
    for s in [
        "",
        ".",
        "1e",
        "+-5",
        "1_000",
        "0x10",
        "0x1p4",
        "inf",
        "-Inf",
        "5\x00",
        "NaN\x00",
        "- NaN",
        "\u{a0}5",
        "\u{2003}5",
        "\u{85}5",
        "\u{feff}5",
        "\u{665}",
        "\u{130}nfinity",
        "\u{131}nfinity",
        "\u{2003}NaN",
        &format!("{nines}x"),
    ] {
        refusals.push((
            cast(ColumnType::Float, Cell::Str(s.into())),
            type_error(&format!("cannot cast '{s}' to float")),
        ));
    }
    for s in [
        "",
        "2026-1-1",
        "2023-02-29",
        "2026-13-01",
        "2026-12-25T00:00:00Z",
        " 2026-12-25",
        "10000-01-01",
        "2026-12-2\u{665}",
        "25/12/2026",
    ] {
        let want = type_error(&format!(
            "cannot cast '{s}' to date: not a canonical YYYY-MM-DD"
        ));
        refusals.push((cast(ColumnType::Date, Cell::Str(s.into())), want));
    }
    for (ty, s) in [
        (ColumnType::Timestamp, "2026-12-25"),
        (ColumnType::Timestamp, "2026-12-25T24:00:00Z"),
        (ColumnType::Timestamp, "2026-12-25T10:20:60Z"),
        (ColumnType::Timestamp, "2026-12-25T10:20:30+00:00"),
        (ColumnType::Timestamp, "2023-02-29T00:00:00Z"),
        (ColumnType::Timestamp, "2026-12-25T10:20:30.5Z"),
        (ColumnType::TimestampMs, "2026-12-25T10:20:30.50Z"),
        (ColumnType::TimestampMs, "2026-12-25T10:20:30.Z"),
        (ColumnType::TimestampMs, "2026-12-25T10:20:30.1234Z"),
        (ColumnType::TimestampUs, "2026-12-25T10:20:30.1234567Z"),
        (ColumnType::TimestampNs, "2026-12-25T10:20:30.1234567891Z"),
    ] {
        let want = type_error(&format!(
            "cannot cast '{s}' to timestamp: not a canonical instant of its unit"
        ));
        refusals.push((cast(ty, Cell::Str(s.into())), want));
    }
    // datePart reads digits alone, so no text a cast to int reads around them.
    for s in [" 202-12-25", "1_00-12-25", "\u{a0}202-12-25", "202\0-12-25"] {
        let want = type_error(&format!("datePart: unparseable component in '{s}'"));
        refusals.push((part("year", s), want));
    }

    let mut wrong = Vec::new();
    for (expr, want) in refusals {
        // Met where the cell would enter a column, and inside a filter.
        for got in [derive(&expr), filter(&expr)] {
            if got != Err(want.clone()) {
                wrong.push(format!("{expr:.80?}: {got:.200?}, want {want:.200?}"));
            }
        }
    }

    let mut answers: Vec<(ColExpr, Cell)> = [
        (
            ColumnType::Int,
            Cell::Float(2_147_483_647.0),
            Cell::Int(2_147_483_647),
        ),
        (
            ColumnType::Int,
            Cell::Float(-2_147_483_648.0),
            Cell::Int(-2_147_483_648),
        ),
        (ColumnType::Int, Cell::Float(-2.9), Cell::Int(-2)),
        (ColumnType::Int, Cell::Float(-0.5), Cell::Int(0)),
        // A decimal is truncated first, so its bound is on the integer.
        (
            ColumnType::Int,
            text(Cell::Decimal, "2147483647.5"),
            Cell::Int(2_147_483_647),
        ),
        (
            ColumnType::Int,
            text(Cell::Decimal, "-2147483648.9"),
            Cell::Int(-2_147_483_648),
        ),
        (
            ColumnType::Int,
            text(Cell::Str, " \t\n\x0b\x0c\r+5 \t\n\x0b\x0c\r"),
            Cell::Int(5),
        ),
        (
            ColumnType::Int,
            text(Cell::Str, "-2147483648"),
            Cell::Int(-2_147_483_648),
        ),
        (ColumnType::Int, text(Cell::Str, "-0"), Cell::Int(0)),
        (
            ColumnType::Int,
            text(Cell::Str, &format!("{zeros}7")),
            Cell::Int(7),
        ),
        (
            ColumnType::Float,
            text(Cell::Str, " \t\n\x0b\x0c\r-.5e1 \t\n\x0b\x0c\r"),
            Cell::Float(-5.0),
        ),
        (ColumnType::Float, text(Cell::Str, "5."), Cell::Float(5.0)),
        (
            ColumnType::Float,
            text(Cell::Str, "1e999"),
            Cell::Float(f64::INFINITY),
        ),
        (
            ColumnType::Float,
            text(Cell::Str, "-1e999"),
            Cell::Float(f64::NEG_INFINITY),
        ),
        (
            ColumnType::Float,
            text(Cell::Str, &nines),
            Cell::Float(f64::INFINITY),
        ),
        (
            ColumnType::Float,
            text(Cell::Str, "1e-999"),
            Cell::Float(0.0),
        ),
        (
            ColumnType::Float,
            text(Cell::Str, "-1e-999"),
            Cell::Float(-0.0),
        ),
        (
            ColumnType::Float,
            text(Cell::Str, &format!("{zeros}7")),
            Cell::Float(7.0),
        ),
        (
            ColumnType::Float,
            text(Cell::Str, "nAn"),
            Cell::Float(f64::NAN),
        ),
        (
            ColumnType::Float,
            text(Cell::Str, "-NaN"),
            Cell::Float(f64::NAN),
        ),
        (
            ColumnType::Float,
            text(Cell::Str, " Infinity "),
            Cell::Float(f64::INFINITY),
        ),
        (
            ColumnType::Float,
            text(Cell::Str, "+INFINITY"),
            Cell::Float(f64::INFINITY),
        ),
        (
            ColumnType::Float,
            text(Cell::Str, "-infinity"),
            Cell::Float(f64::NEG_INFINITY),
        ),
        (
            ColumnType::Date,
            text(Cell::Str, "0000-02-29"),
            text(Cell::Date, "0000-02-29"),
        ),
        (
            ColumnType::Date,
            text(Cell::Str, "9999-12-31"),
            text(Cell::Date, "9999-12-31"),
        ),
        (
            ColumnType::Date,
            text(Cell::Timestamp, "2026-12-25T23:59:59.999999999Z"),
            text(Cell::Date, "2026-12-25"),
        ),
        (
            ColumnType::Date,
            text(Cell::Timestamp, "1969-12-31T23:59:59.5Z"),
            text(Cell::Date, "1969-12-31"),
        ),
        (
            ColumnType::Timestamp,
            text(Cell::Str, "2026-12-25T10:20:30Z"),
            text(Cell::Timestamp, "2026-12-25T10:20:30Z"),
        ),
        (
            ColumnType::TimestampMs,
            text(Cell::Str, "2026-12-25T10:20:30Z"),
            text(Cell::Timestamp, "2026-12-25T10:20:30Z"),
        ),
        (
            ColumnType::TimestampMs,
            text(Cell::Str, "2026-12-25T10:20:30.123Z"),
            text(Cell::Timestamp, "2026-12-25T10:20:30.123Z"),
        ),
        (
            ColumnType::TimestampUs,
            text(Cell::Str, "2026-12-25T10:20:30.123456Z"),
            text(Cell::Timestamp, "2026-12-25T10:20:30.123456Z"),
        ),
        (
            ColumnType::TimestampNs,
            text(Cell::Str, "2026-12-25T10:20:30.123456789Z"),
            text(Cell::Timestamp, "2026-12-25T10:20:30.123456789Z"),
        ),
        // Below here is a cast the phase does not name, which answers as it did.
        (ColumnType::Int, Cell::Int(-3), Cell::Int(-3)),
        (ColumnType::Int, Cell::Bool(true), Cell::Int(1)),
        (ColumnType::Float, Cell::Int(3), Cell::Float(3.0)),
        (
            ColumnType::Float,
            Cell::Float(f64::NAN),
            Cell::Float(f64::NAN),
        ),
        (
            ColumnType::Float,
            text(Cell::Decimal, "0.1"),
            Cell::Float(0.1),
        ),
        (ColumnType::Bool, Cell::Int(2), Cell::Bool(true)),
        (
            ColumnType::Date,
            text(Cell::Date, "2026-12-25"),
            text(Cell::Date, "2026-12-25"),
        ),
        (
            ColumnType::Timestamp,
            text(Cell::Timestamp, "2026-12-25T10:20:30Z"),
            text(Cell::Timestamp, "2026-12-25T10:20:30Z"),
        ),
        (ColumnType::Str, Cell::Float(0.5), text(Cell::Str, "0.5")),
        (
            ColumnType::Str,
            text(Cell::Timestamp, "2026-12-25T10:20:30Z"),
            text(Cell::Str, "2026-12-25T10:20:30Z"),
        ),
        (
            ColumnType::Decimal,
            text(Cell::Str, "12.50"),
            text(Cell::Decimal, "12.5"),
        ),
        (
            ColumnType::Decimal,
            Cell::Float(0.1),
            text(Cell::Decimal, "0.1"),
        ),
        (ColumnType::Int, Cell::Null, Cell::Null),
    ]
    .into_iter()
    .map(|(ty, cell, want)| (cast(ty, cell), want))
    .collect();
    answers.push((part("month", "2026-12-25"), Cell::Int(12)));
    for (expr, want) in answers {
        let got = derive(&expr);
        if !got
            .as_ref()
            .is_ok_and(|t| same_bits(&t.columns[1].cells[0], &want))
        {
            wrong.push(format!("{expr:?}: {got:?}, want {want:?}"));
        }
    }
    assert!(
        wrong.is_empty(),
        "{} wrong:\n{}",
        wrong.len(),
        wrong.join("\n")
    );
}

/// Each expression, derived over a one-row table, is the answer or the refusal beside
/// it. Every wrong one is named.
fn check(cases: Vec<(ColExpr, Result<Cell, EvalError>)>) {
    let input = Table {
        schema: schema(&[("k", ColumnType::Int)]),
        columns: vec![column("k", ColumnType::Int, vec![Cell::Int(1)])],
    };
    let mut wrong = Vec::new();
    for (expr, want) in cases {
        // Caught so that one run names every text that panics.
        let got = std::panic::catch_unwind(|| {
            eval_pipeline(
                &[TransformStep::Derive {
                    name: "o".into(),
                    expr: expr.clone(),
                }],
                &input,
            )
            .map(|t| t.columns[1].cells[0].clone())
        });
        match got {
            Ok(got) if got == want => {}
            Ok(got) => wrong.push(format!("{expr:?}: {got:?}, want {want:?}")),
            Err(_) => wrong.push(format!("{expr:?}: panicked, want {want:?}")),
        }
    }
    assert!(
        wrong.is_empty(),
        "{} wrong:\n{}",
        wrong.len(),
        wrong.join("\n")
    );
}

/// A cast of an instant to a timestamp unit answers the instant where the unit holds
/// its fraction, and is refused where it does not (Phase 3294). The value decides, not
/// the type of its column.
#[test]
fn an_instant_is_cast_only_to_a_unit_that_holds_it() {
    let units = [
        ColumnType::Timestamp,
        ColumnType::TimestampMs,
        ColumnType::TimestampUs,
        ColumnType::TimestampNs,
    ];
    let cast = |column_type: ColumnType, expr: ColExpr| ColExpr::Cast {
        column_type,
        expr: Box::new(expr),
    };
    let finer = |s: &str, ty: ColumnType, need: ColumnType| {
        let (ty, need) = (ty.as_str(), need.as_str());
        EvalError::TypeError {
            detail: format!(
                "cannot cast '{s}' to {ty}: a {ty} value's fraction is finer than the target unit holds: {need} or finer is needed"
            ),
        }
    };
    let mut cases = Vec::new();
    for (fraction, coarsest) in [
        ("", 0),
        (".5", 1),
        (".123", 1),
        (".1234", 2),
        (".000001", 2),
        (".1234567", 3),
        (".000000001", 3),
    ] {
        let s = format!("1969-12-31T23:59:59{fraction}Z");
        for (i, &ty) in units.iter().enumerate() {
            let cell = Cell::Timestamp(s.clone());
            let want = if i >= coarsest {
                Ok(cell.clone())
            } else {
                Err(finer(&s, ty, units[coarsest]))
            };
            cases.push((cast(ty, lit(cell)), want));
        }
    }
    // A null, and a cell whose text is no canonical instant, are cast as they were.
    for ty in units {
        for cell in [
            Cell::Null,
            Cell::Timestamp("2026-12-25".into()),
            Cell::Timestamp("2026-12-25T10:20:30.50Z".into()),
        ] {
            cases.push((cast(ty, lit(cell.clone())), Ok(cell)));
        }
    }
    check(cases);

    // The refusal is the cast's own, though no column takes its answer.
    let over = |s: &str, expr: &ColExpr| {
        let ty = ColumnType::TimestampMs;
        let input = Table {
            schema: schema(&[("t", ty)]),
            columns: vec![column("t", ty, vec![Cell::Timestamp(s.into())])],
        };
        let step = TransformStep::Derive {
            name: "o".into(),
            expr: expr.clone(),
        };
        eval_pipeline(&[step], &input)
    };
    let to_second = cast(ColumnType::Timestamp, col("t"));
    let half = "2026-12-25T10:20:30.5Z";
    for expr in [
        to_second.clone(),
        ColExpr::Binary {
            op: BinOp::Eq,
            left: Box::new(to_second.clone()),
            right: Box::new(col("t")),
        },
        ColExpr::IsNull {
            expr: Box::new(to_second.clone()),
        },
        cast(ColumnType::TimestampMs, to_second.clone()),
        cast(ColumnType::Str, to_second.clone()),
        cast(ColumnType::Date, to_second.clone()),
    ] {
        let want = finer(half, ColumnType::Timestamp, ColumnType::TimestampMs);
        assert_eq!(over(half, &expr), Err(want), "{expr:?}");
        let whole = over("2026-12-25T10:20:30Z", &expr);
        assert!(whole.is_ok(), "{expr:?}: {whole:?}");
    }
}

/// `DateDiffDays` reads the first ten characters of a text and `DatePart` the
/// characters of its part, both counted in UTF-16 units, as the reference does
/// (Phase 3267).
#[test]
fn date_text_is_read_as_the_reference_reads_it() {
    let text = |s: &str| Cell::Str(s.into());
    let apply = |func: ScalarFn, a: Cell, b: Cell| ColExpr::Apply {
        func,
        args: vec![lit(a), lit(b)],
    };
    let type_error = |detail: String| Err(EvalError::TypeError { detail });
    let good = || text("2026-12-25");

    let mut cases: Vec<(ColExpr, Result<Cell, EvalError>)> = Vec::new();
    for c in [
        // Days that do not exist.
        "2026-02-31",
        "2026-04-31",
        "2025-02-29",
        "1900-02-29",
        "2026-13-01",
        "2026-00-10",
        "2026-01-00",
        "2026-01-32",
        "2026-02-31T10:20:30Z",
        // A signed or padded part, and other forms that are no date.
        "+026-01-01",
        "-026-01-01",
        "2026-+1-01",
        "2026-01-+1",
        " 026-01-01",
        "2026- 1-01",
        "2026-1 -01",
        "2026-01- 1",
        "2026/01/01",
        "2026-1-1",
        "2026-01-0",
        "",
        // A character outside ASCII in the first ten, cut or whole.
        "202\u{e9}-12-25",
        "20\u{e9}-12-25",
        "2026-\u{e9}-25",
        "2026-12-\u{e9}",
        "2026-12-2\u{e9}",
        "2026-12-2\u{65e5}",
        "2026-12-2\u{1f600}",
        "\u{e9}2026-12-25",
        "2026-12-\u{662}\u{665}",
    ]
    .map(text)
    .into_iter()
    .chain([
        Cell::Date("2026-02-31".into()),
        Cell::Timestamp("2026-02-31T10:20:30Z".into()),
    ]) {
        let (Cell::Str(s) | Cell::Date(s) | Cell::Timestamp(s)) = &c else {
            unreachable!("every case is text")
        };
        let want = type_error(format!("dateDiffDays: '{s}' is not YYYY-MM-DD[...]"));
        for (a, b) in [(c.clone(), good()), (good(), c.clone())] {
            cases.push((apply(ScalarFn::DateDiffDays, a, b), want.clone()));
        }
    }
    for (from, to, want) in [
        ("1970-01-01", "1970-01-02", 1),
        ("1970-01-01", "1969-12-31", -1),
        ("1969-12-31", "1970-01-01", 1),
        ("2024-02-28", "2024-02-29", 1),
        ("2024-02-28", "2024-03-01", 2),
        ("1900-02-28", "1900-03-01", 1),
        ("0000-02-28", "0000-03-01", 2),
        ("0000-01-01", "1970-01-01", 719_528),
        ("0000-01-01", "9999-12-31", 3_652_424),
        // What follows the first ten characters is not read.
        ("2026-12-24\u{65e5}", "2026-12-25 25:61\u{1f600}", 1),
    ] {
        cases.push((
            apply(ScalarFn::DateDiffDays, text(from), text(to)),
            Ok(Cell::Int(want)),
        ));
    }
    cases.push((
        apply(
            ScalarFn::DateDiffDays,
            Cell::Date("2026-12-24".into()),
            Cell::Timestamp("2026-12-25T23:59:59.5Z".into()),
        ),
        Ok(Cell::Int(1)),
    ));

    for (part, s, want) in [
        ("year", "0000-01-01", 0),
        ("year", "9999-12-31", 9999),
        ("month", "2024-02-29", 2),
        ("day", "2024-02-29", 29),
        ("day", "1969-12-31", 31),
        // Text that names no day, which `DatePart` answers.
        ("day", "2026-02-31", 31),
        ("month", "2026-13-01", 13),
        // A character counts its UTF-16 units: one below U+10000, two above.
        ("month", "202\u{e9}-12-25", 12),
        ("day", "202\u{e9}-12-25", 25),
        ("month", "202\u{65e5}-12-25", 12),
        ("day", "202\u{65e5}-12-25", 25),
        ("month", "2026\u{65e5}12\u{65e5}25", 12),
        ("day", "2026\u{65e5}12\u{65e5}25", 25),
        ("month", "\u{1f600}26-12-25", 12),
        ("day", "\u{1f600}26-12-25", 25),
        ("year", "2026-12-25\u{e9}", 2026),
        ("month", "2026-12-25\u{e9}", 12),
        ("day", "2026-12-25\u{e9}", 25),
    ] {
        cases.push((
            apply(ScalarFn::DatePart, text(part), text(s)),
            Ok(Cell::Int(want)),
        ));
    }
    for (part, s) in [
        ("year", "202\u{e9}-12-25"),
        ("year", "202\u{65e5}-12-25"),
        ("month", "2026-1\u{e9}-25"),
        ("day", "2026-12-2\u{e9}"),
        ("day", "2026-12-2\u{65e5}"),
        // The slice cuts a surrogate pair: at its end, and at its start.
        ("year", "202\u{1f600}-12-25"),
        ("month", "2026-1\u{1f600}-25"),
        ("day", "2026-12-2\u{1f600}"),
        ("day", "2026-12\u{1f600}25"),
        ("year", "\u{1f600}\u{1f600}"),
    ] {
        let want = type_error(format!("datePart: unparseable component in '{s}'"));
        cases.push((apply(ScalarFn::DatePart, text(part), text(s)), want));
    }
    // Enough bytes that are fewer units than the part ends at.
    for (part, s) in [
        ("year", "\u{65e5}2"),
        ("month", "2026\u{e9}1"),
        ("day", "2026-12\u{e9}2"),
    ] {
        let want = type_error(format!("datePart: '{s}' too short for {part}"));
        cases.push((apply(ScalarFn::DatePart, text(part), text(s)), want));
    }

    check(cases);
}

/// `Length` and `Substr` count UTF-16 units, `Substr` refuses a cut between the two
/// halves of a character above U+FFFF, and `DatePart` reads a part that is all ASCII
/// digits, as the reference does (Phase 3268).
#[test]
fn text_is_counted_and_cut_as_the_reference_does() {
    let text = |s: &str| Cell::Str(s.into());
    let apply = |func: ScalarFn, args: Vec<Cell>| ColExpr::Apply {
        func,
        args: args.into_iter().map(lit).collect(),
    };
    let type_error = |detail: String| Err(EvalError::TypeError { detail });

    let mut cases: Vec<(ColExpr, Result<Cell, EvalError>)> = Vec::new();
    for (s, want) in [
        ("", 0),
        ("abc", 3),
        ("caf\u{e9}", 4),
        ("\u{20ac}", 1),
        ("\u{ffff}", 1),
        ("a\u{1f600}b", 4),
        ("\u{10000}\u{10ffff}", 4),
    ] {
        cases.push((apply(ScalarFn::Length, vec![text(s)]), Ok(Cell::Int(want))));
    }

    let substr = |s: &str, start: i64, len: i64| {
        apply(
            ScalarFn::Substr,
            vec![text(s), Cell::Int(start), Cell::Int(len)],
        )
    };
    for (s, start, len, want) in [
        // No character above U+FFFF: these answers do not move.
        ("hello", 1, 3, "ell"),
        ("hello", -2, 2, "he"),
        ("hello", 3, 99, "lo"),
        ("hello", 99, 1, ""),
        ("hello", 2, 0, ""),
        ("hello", 2, -1, ""),
        ("", 0, 1, ""),
        ("\u{e9}\u{20ac}\u{ffff}", 1, 2, "\u{20ac}\u{ffff}"),
        // One above it is two units, taken whole.
        ("a\u{1f600}b", 1, 2, "\u{1f600}"),
        ("a\u{1f600}b", 3, 1, "b"),
        ("\u{1f600}hello", 0, 3, "\u{1f600}h"),
        ("a\u{1f600}b", 1, 0, ""),
        ("a\u{1f600}b", 3, -1, ""),
        ("a\u{1f600}", 1, 99, "\u{1f600}"),
        ("\u{1f600}\u{1f601}", 2, 2, "\u{1f601}"),
        ("\u{1f600}", 99, 1, ""),
    ] {
        cases.push((substr(s, start, len), Ok(text(want))));
    }
    for (s, start, len, at) in [
        // The start, then the end, then the end from a start below zero.
        ("a\u{1f600}b", 2, 2, 2),
        ("a\u{1f600}b", 1, 1, 2),
        ("a\u{1f600}b", -5, 2, 2),
        // No length, a negative one, and one past the end.
        ("a\u{1f600}b", 2, 0, 2),
        ("a\u{1f600}b", 2, -1, 2),
        ("a\u{1f600}b", 2, 99, 2),
        // Both, where the start is named, and the end alone inside the second.
        ("\u{1f600}\u{1f601}", 1, 2, 1),
        ("\u{1f600}\u{1f601}", 0, 3, 3),
    ] {
        let want = type_error(format!(
            "substr: a cut at position {at} splits a character above U+FFFF"
        ));
        cases.push((substr(s, start, len), want));
    }

    for (part, s) in [
        // A signed part, and one with white space beside its digits.
        ("year", "+026-12-25"),
        ("year", "-026-12-25"),
        ("month", "2026--5-07"),
        ("month", "2026-+5-07"),
        ("day", "2026-12-+5"),
        ("year", " 026-12-25"),
        ("month", "2026- 5-07"),
        ("month", "2026-\t5-07"),
        ("day", "2026-12-5 "),
        ("month", "2026-0\u{665}-07"),
        ("month", "\u{e9}2026-12-25"),
    ] {
        let want = type_error(format!("datePart: unparseable component in '{s}'"));
        cases.push((apply(ScalarFn::DatePart, vec![text(part), text(s)]), want));
    }
    for (part, date, want) in [
        ("year", text("2026-12-25"), 2026),
        ("month", Cell::Date("2026-05-07".into()), 5),
        ("day", Cell::Timestamp("2026-05-07T23:59:59Z".into()), 7),
        ("year", text("0000-00-00"), 0),
        // A part is not held to a range.
        ("day", text("2026-02-31"), 31),
        ("month", text("2026-99-01"), 99),
    ] {
        cases.push((
            apply(ScalarFn::DatePart, vec![text(part), date]),
            Ok(Cell::Int(want)),
        ));
    }
    check(cases);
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

/// Texts in the reference's order, by UTF-16 unit: a character above U+FFFF stands below
/// U+E000 to U+FFFF, alone and after a shared opening. The texts that hold none above it
/// stand in the order of their bytes.
const TEXTS_IN_ORDER: [&str; 22] = [
    "",
    "A",
    "a",
    "ab",
    "aé",
    "a\u{d7ff}",
    "a😀",
    "a\u{e000}",
    "aＡ",
    "a\u{ffff}",
    "b",
    "é",
    "\u{d7ff}",
    "\u{10000}",
    "😀",
    "😀a",
    "😁",
    "\u{10ffff}",
    "\u{e000}",
    "Ａ",
    "Ａa",
    "\u{ffff}",
];

/// Phase 3278: every step that orders text orders it by UTF-16 unit, as the reference does.
#[test]
fn text_is_ordered_as_the_reference_orders_it() {
    let texts: Vec<Cell> = TEXTS_IN_ORDER.map(|s| Cell::Str(s.into())).to_vec();
    let backwards: Vec<Cell> = texts.iter().rev().cloned().collect();
    let places: Vec<Cell> = (1..=texts.len() as i64).rev().map(Cell::Int).collect();
    // `x` is the texts from the last to the first, `k` one key, `n` the place of each.
    let table = Table {
        schema: schema(&[
            ("x", ColumnType::Str),
            ("k", ColumnType::Str),
            ("n", ColumnType::Int),
        ]),
        columns: vec![
            column("x", ColumnType::Str, backwards.clone()),
            column(
                "k",
                ColumnType::Str,
                vec![Cell::Str("k".into()); texts.len()],
            ),
            column("n", ColumnType::Int, places.clone()),
        ],
    };
    let key = |name: &str, dir| SortKey {
        col: name.into(),
        dir,
    };
    let answer = |step: TransformStep| eval_pipeline(&[step], &table).unwrap();

    let sorted = |by: Vec<SortKey>| {
        col_named(&answer(TransformStep::Sort { by }), "x")
            .cells
            .clone()
    };
    assert_eq!(sorted(vec![key("x", SortDir::Asc)]), texts);
    assert_eq!(sorted(vec![key("x", SortDir::Desc)]), backwards);
    assert_eq!(
        sorted(vec![key("k", SortDir::Asc), key("x", SortDir::Asc)]),
        texts
    );

    let window = |func| {
        let step = TransformStep::Window {
            partition_by: vec!["k".into()],
            order_by: vec![key("x", SortDir::Asc)],
            func,
            of: "x".into(),
            alias: "o".into(),
        };
        col_named(&answer(step), "o").cells.clone()
    };
    assert_eq!(window(WindowFn::Rank), places);
    assert_eq!(window(WindowFn::RowNumber), places);
    assert_eq!(
        window(WindowFn::Lag),
        [&backwards[1..], &[Cell::Null]].concat()
    );
    assert_eq!(
        window(WindowFn::Lead),
        [&[Cell::Null], &backwards[..texts.len() - 1]].concat()
    );

    let pivoted = answer(TransformStep::Pivot {
        index: vec!["k".into()],
        on: "x".into(),
        values: "n".into(),
        agg: AggFn::Min,
    });
    let names: Vec<&str> = pivoted.schema[1..]
        .iter()
        .map(|e| e.name.as_str())
        .collect();
    assert_eq!(names, TEXTS_IN_ORDER);

    let mut cases = Vec::new();
    for (i, a) in texts.iter().enumerate() {
        for (j, b) in texts.iter().enumerate() {
            for (op, want) in [
                (BinOp::Eq, i == j),
                (BinOp::Ne, i != j),
                (BinOp::Lt, i < j),
                (BinOp::Le, i <= j),
                (BinOp::Gt, i > j),
                (BinOp::Ge, i >= j),
            ] {
                let compared = ColExpr::Binary {
                    op,
                    left: Box::new(lit(a.clone())),
                    right: Box::new(lit(b.clone())),
                };
                cases.push((compared, Ok(Cell::Bool(want))));
            }
            let (low, high) = (&texts[i.min(j)], &texts[i.max(j)]);
            for (func, want) in [(ScalarFn::Least, low), (ScalarFn::Greatest, high)] {
                let args = vec![lit(a.clone()), lit(b.clone())];
                cases.push((ColExpr::Apply { func, args }, Ok(want.clone())));
            }
            let two = Table {
                schema: schema(&[("x", ColumnType::Str)]),
                columns: vec![column("x", ColumnType::Str, vec![a.clone(), b.clone()])],
            };
            for (func, want) in [(AggFn::Min, low), (AggFn::Max, high)] {
                let step = TransformStep::GroupBy {
                    keys: vec![],
                    aggs: vec![Agg {
                        name: "o".into(),
                        func,
                        of: "x".into(),
                    }],
                };
                let out = eval_pipeline(&[step], &two).unwrap();
                assert_eq!(
                    out.columns[0].cells,
                    std::slice::from_ref(want),
                    "{func:?} {a:?} {b:?}"
                );
            }
        }
    }
    check(cases);
}

/// A node whose transform reads `source`, over no steps.
fn transform_node(source: &str) -> String {
    format!(
        r#"{{"id":"m","kind":{{"$type":"Metric","label":"L","value":{{"$type":"Transform","pipeline":[],"source":{source}}}}}}}"#
    )
}

/// The columns a source with no schema is given, in the order it is given them.
fn inferred(source: &str) -> Vec<String> {
    let node = decode_node(&transform_node(source)).unwrap_or_else(|e| panic!("{source}: {e:?}"));
    let NodeKind::Metric(metric) = &node.kind else {
        panic!("{source}: not a metric");
    };
    let Binding::Transform {
        source: TransformSource::Data(DataSource::Embedded { schema, columns }),
        ..
    } = &metric.value
    else {
        panic!("{source}: no embedded table");
    };
    let names: Vec<String> = schema.iter().map(|e| e.name.clone()).collect();
    assert!(columns.iter().map(|c| &c.name).eq(&names), "{source}");
    names
}

/// The object `{name: cell, ...}`, its members in the order of `names`.
fn members(names: &[&str], cell: &str) -> String {
    let each: Vec<String> = names.iter().map(|n| format!("\"{n}\":{cell}")).collect();
    format!("{{{}}}", each.join(","))
}

fn backwards() -> Vec<&'static str> {
    TEXTS_IN_ORDER.into_iter().rev().collect()
}

/// Phase 3285: with no schema, the columns are the names by UTF-16 unit.
#[test]
fn inferred_columns_stand_in_the_order_of_their_names_units() {
    let source = format!(r#"{{"columns":{}}}"#, members(&backwards(), "[1]"));
    assert_eq!(inferred(&source), TEXTS_IN_ORDER);
}

/// Phase 3285: and so are the columns of a source written as rows.
#[test]
fn columns_inferred_from_rows_stand_in_the_same_order() {
    let source = format!("[{}]", members(&backwards(), "1"));
    assert_eq!(inferred(&source), TEXTS_IN_ORDER);
}

/// Phase 3285: of two columns that cannot be inferred, the refusal names the first.
#[test]
fn the_first_column_that_cannot_be_inferred_is_the_one_named() {
    for opening in ["", "ab"] {
        for other in ["\u{e000}", "Ａ", "\u{ffff}"] {
            let (emoji, other) = (format!("{opening}😀"), format!("{opening}{other}"));
            let source = format!(r#"{{"columns":{}}}"#, members(&[&other, &emoji], "[null]"));
            let refused = decode_node(&transform_node(&source)).unwrap_err();
            let wanted = format!("malformed: {emoji}: cannot infer");
            assert!(refused.message.starts_with(&wanted), "{refused:?}");
        }
    }
}

/// Phase 3285: names that hold no character above U+FFFF are inferred in the order of
/// their characters, as they were.
#[test]
fn names_with_no_character_above_the_bmp_keep_their_order() {
    let mut names = backwards();
    names.retain(|n| n.chars().all(|c| c <= '\u{ffff}'));
    let mut by_character = names.clone();
    by_character.sort_unstable();
    let source = format!(r#"{{"columns":{}}}"#, members(&names, "[1]"));
    assert_eq!(inferred(&source), by_character);
}

/// Phase 3285: a reference to a name that is not bound lists the bound names by UTF-16
/// unit, at each of the three places that refuse one.
#[test]
fn an_unbound_name_lists_the_bound_ones_in_the_order_of_their_units() {
    let env: EvalEnv = TEXTS_IN_ORDER
        .iter()
        .map(|n| (n.to_string(), Cell::Int(1)))
        .collect();
    let table = Table {
        schema: schema(&[("x", ColumnType::Float)]),
        columns: vec![column("x", ColumnType::Float, vec![Cell::Float(1.5)])],
    };
    let unbound = [
        ColExpr::Param { name: "zz".into() },
        ColExpr::InParam {
            subject: Box::new(col("x")),
            name: "zz".into(),
        },
        ColExpr::Rounded {
            expr: Box::new(col("x")),
            rounding: Rounding {
                mode: RoundingMode::HalfEven,
                scale: RoundingScale::Param("zz".into()),
            },
        },
    ];
    let differ: Vec<String> = unbound
        .into_iter()
        .filter_map(|expr| {
            let shown = format!("{expr:?}");
            let step = TransformStep::Derive {
                name: "y".into(),
                expr,
            };
            let refused = eval_pipeline_in_env(&env, &[step], &table).unwrap_err();
            let wanted = EvalError::UnboundParam {
                name: "zz".into(),
                bound: TEXTS_IN_ORDER.map(String::from).to_vec(),
            };
            (refused != wanted).then_some(shown)
        })
        .collect();
    assert!(differ.is_empty(), "out of order at {differ:#?}");
}

/// Phase 3285: a `Print` action's refusal names its first member by UTF-16 unit.
#[test]
fn a_print_refusal_names_the_first_member_by_its_units() {
    let doc = r#"{"id":"b","kind":{"$type":"Button","label":"L","onClick":{"$type":"Print","Ａ":1,"😀":1}}}"#;
    assert_eq!(decode_node(doc).unwrap_err().path, "$.kind.onClick.😀");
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

/// Phase 3277: a float exactly halfway between two shortest digit strings becomes
/// text with the even last digit, in an expression and on the wire; and a cast to any
/// timestamp unit is refused in the same words.
#[test]
// The exact value of a float is what makes it a tie, so it is written out.
#[allow(clippy::excessive_precision)]
fn a_float_on_a_tie_and_a_timestamp_refusal_read_as_the_reference_does() {
    let input = Table {
        schema: schema(&[("k", ColumnType::Int)]),
        columns: vec![column("k", ColumnType::Int, vec![Cell::Int(1)])],
    };
    let derive = |expr: ColExpr| {
        let step = TransformStep::Derive {
            name: "o".into(),
            expr,
        };
        eval_pipeline(&[step], &input).map(|t| t.columns[1].cells[0].clone())
    };
    let cast = |ty: ColumnType, cell: Cell| {
        derive(ColExpr::Cast {
            column_type: ty,
            expr: Box::new(lit(cell)),
        })
    };

    for (f, text) in [
        (1_065_093_477_613_301.25, "1065093477613301.2"),
        (-1_065_093_477_613_301.25, "-1065093477613301.2"),
        (1_065_093_477_613_301.75, "1065093477613301.8"),
        (3_297_602.240_722_656_25, "3297602.2407226562"),
        // The lower string of 2^-24 reads back as another float, so it stays.
        (1.0 / 16_777_216.0, "5.960464477539063E-08"),
    ] {
        assert_eq!(
            cast(ColumnType::Str, Cell::Float(f)),
            Ok(Cell::Str(text.into()))
        );
        let concat = derive(ColExpr::Apply {
            func: ScalarFn::Concat,
            args: vec![lit(Cell::Str("a".into())), lit(Cell::Float(f))],
        });
        assert_eq!(concat, Ok(Cell::Str(format!("a{text}"))));

        let node = format!(
            r#"{{"id":"m","kind":{{"$type":"Metric","label":"R","value":{{"$type":"Static","value":{text}}}}}}}"#
        );
        assert_eq!(encode_node(&decode_node(&node).unwrap()), node);
    }
    assert_eq!(
        cast(ColumnType::Decimal, Cell::Float(1_065_093_477_613_301.25)),
        Ok(Cell::Decimal("1065093477613301.2".into()))
    );

    for ty in [
        ColumnType::Timestamp,
        ColumnType::TimestampMs,
        ColumnType::TimestampUs,
        ColumnType::TimestampNs,
    ] {
        for cell in [
            Cell::Int(1),
            Cell::Float(1.5),
            Cell::Bool(true),
            Cell::Date("2026-12-27".into()),
        ] {
            let detail = "cannot cast to timestamp".to_string();
            assert_eq!(cast(ty, cell), Err(EvalError::TypeError { detail }));
        }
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
