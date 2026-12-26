//! `Upper` and `Lower` answer from the reference's own case table (Phase 3269).
//!
//! `src/core/unicode/case-mapping.json` is a byte-for-byte copy of the table the
//! reference released. `src/core/case_table.rs` holds its pairs as runs and is
//! written from the copy, never by hand:
//!
//! ```sh
//! FUARAN_CASE_TABLE_REGENERATE=1 cargo test --test text_case the_generated_table
//! ```

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::PathBuf;

use fuaran_rs::canonical::{JVal, parse};
use fuaran_rs::opstream::sha256_hex;
use fuaran_rs::transform::{Table, eval_pipeline};
use fuaran_rs::wire::{
    Cell, ColExpr, ColumnType, DataColumn, ScalarFn, SchemaEntry, TransformStep,
};

/// The checksum of the table the reference released.
const RELEASED: &str = "1dc465368b67be29ee2fc0388d1376e065c06d3e96bd6a6002cbee053a1dca79";

const REGENERATE_ENV: &str = "FUARAN_CASE_TABLE_REGENERATE";

fn core_file(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("src/core")
        .join(name)
}

fn read(name: &str) -> String {
    let path = core_file(name);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("reading {}: {e}", path.display()))
}

/// The pairs of one direction of the copy, in its ascending order.
fn pairs(direction: &str) -> Vec<(u32, u32)> {
    let table = parse(&read("unicode/case-mapping.json")).expect("the case table parses");
    let Some(JVal::Arr(rows)) = table.field(direction) else {
        panic!("the case table holds no {direction}");
    };
    let code = |v: &JVal| match v {
        JVal::Num(n) if n.fract() == 0.0 => *n as u32,
        other => panic!("not a code point: {other:?}"),
    };
    rows.iter()
        .map(|row| match row {
            JVal::Arr(p) if p.len() == 2 => (code(&p[0]), code(&p[1])),
            other => panic!("not a pair: {other:?}"),
        })
        .collect()
}

/// The pairs as runs `(first, last, step, delta)`: neighbouring pairs one or two
/// apart that move by the same distance.
fn runs(pairs: &[(u32, u32)]) -> Vec<(u32, u32, u32, i64)> {
    let mut out = vec![];
    let mut rest = pairs;
    while let Some(&(first, to)) = rest.first() {
        let delta = i64::from(to) - i64::from(first);
        let held = |step: u32| {
            rest.iter()
                .zip(0u32..)
                .take_while(|((cp, to), n)| {
                    *cp == first + step * n && i64::from(*to) - i64::from(*cp) == delta
                })
                .count()
        };
        let (step, n) = if held(2) > held(1) {
            (2, held(2))
        } else {
            (1, held(1))
        };
        out.push((first, first + step * (n as u32 - 1), step, delta));
        rest = &rest[n..];
    }
    out
}

fn generated() -> String {
    let mut out = String::from(
        "//! Generated from `unicode/case-mapping.json` by `tests/text_case.rs`: do not edit.\n\
         //! Made from Unicode data; see NOTICE.\n\n\
         /// `(first, last, step, delta)`: every `step`th code point from `first` to `last`\n\
         /// maps to the one `delta` away.\n\
         pub type Run = (u32, u32, u32, i32);\n",
    );
    for direction in ["upper", "lower"] {
        let runs = runs(&pairs(direction));
        let name = direction.to_ascii_uppercase();
        writeln!(out, "\npub static {name}: [Run; {}] = [", runs.len()).unwrap();
        for (first, last, step, delta) in runs {
            writeln!(out, "    ({first}, {last}, {step}, {delta}),").unwrap();
        }
        out.push_str("];\n");
    }
    out
}

fn change(func: ScalarFn, text: &str) -> String {
    let input = Table {
        schema: vec![SchemaEntry::new("k".to_string(), ColumnType::Int)],
        columns: vec![DataColumn {
            name: "k".to_string(),
            column_type: ColumnType::Int,
            cells: vec![Cell::Int(1)],
        }],
    };
    let step = TransformStep::Derive {
        name: "o".to_string(),
        expr: ColExpr::Apply {
            func,
            args: vec![ColExpr::Lit {
                cell: Cell::Str(text.to_string()),
            }],
        },
    };
    let out = eval_pipeline(&[step], &input).expect("a change of case answers");
    match &out.columns[1].cells[0] {
        Cell::Str(s) => s.clone(),
        other => panic!("not text: {other:?}"),
    }
}

#[test]
fn the_table_is_the_released_one() {
    assert_eq!(
        sha256_hex(&read("unicode/case-mapping.json")),
        RELEASED,
        "take the released file, never edit the copy"
    );
    let pin = parse(&read("unicode/pin.json")).expect("the pin parses");
    let Some(JVal::Arr(files)) = pin.field("files") else {
        panic!("the pin names no files");
    };
    let text = |file: &JVal, member: &str| match file.field(member) {
        Some(JVal::Str(s)) => s.clone(),
        other => panic!("{member}: {other:?}"),
    };
    let named: Vec<_> = files
        .iter()
        .map(|f| (text(f, "file"), text(f, "sha256")))
        .collect();
    assert_eq!(
        named,
        [("case-mapping.json".to_string(), RELEASED.to_string())]
    );
}

#[test]
fn the_generated_table_is_what_the_copy_gives() {
    let want = generated();
    let path = core_file("case_table.rs");
    if std::env::var(REGENERATE_ENV).is_ok_and(|v| !v.trim().is_empty()) {
        std::fs::write(&path, &want).expect("writing the generated table");
        return;
    }
    assert!(
        read("case_table.rs") == want,
        "src/core/case_table.rs is not what the copy gives: regenerate it with \
         {REGENERATE_ENV}=1 cargo test --test text_case the_generated_table"
    );
}

/// Every character there is, in one text: each answers as the copy says, a
/// character in no pair as itself, and none answers with a second character or
/// another count of UTF-16 units.
#[test]
fn every_character_maps_as_the_copy_says() {
    let all: String = (0..=0x10_FFFF).filter_map(char::from_u32).collect();
    for (func, direction) in [(ScalarFn::Upper, "upper"), (ScalarFn::Lower, "lower")] {
        let table: BTreeMap<u32, u32> = pairs(direction).into_iter().collect();
        assert!(table.len() > 1000, "{direction} holds {}", table.len());
        let got = change(func, &all);
        assert_eq!(got.chars().count(), all.chars().count(), "{direction}");
        assert_eq!(got.encode_utf16().count(), all.encode_utf16().count());
        let wrong: Vec<_> = all
            .chars()
            .zip(got.chars())
            .filter(|(from, to)| {
                *to as u32 != *table.get(&(*from as u32)).unwrap_or(&(*from as u32))
            })
            .collect();
        assert!(wrong.is_empty(), "{direction}: {wrong:?}");
    }
}

#[test]
fn each_character_maps_whatever_stands_beside_it() {
    for (text, upper, lower) in [
        ("", "", ""),
        ("aZ 09~\u{0}\t", "AZ 09~\u{0}\t", "az 09~\u{0}\t"),
        // No second character: the sharp s, and the ligature fi.
        ("stra\u{DF}e", "STRA\u{DF}E", "stra\u{DF}e"),
        ("\u{FB01}", "\u{FB01}", "\u{FB01}"),
        // The I with a dot above, and the dotless i.
        ("\u{130}I", "\u{130}I", "ii"),
        ("\u{131}i", "II", "\u{131}i"),
        // A last sigma is as any other; the final form.
        ("\u{39F}\u{3A3}", "\u{39F}\u{3A3}", "\u{3BF}\u{3C3}"),
        ("\u{3C2}", "\u{3A3}", "\u{3C2}"),
        // A title-case letter.
        ("\u{1C5}", "\u{1C4}", "\u{1C6}"),
        // Letters Unicode 16 paired, and those Unicode 17 added.
        ("\u{264}\u{10D70}", "\u{A7CB}\u{10D50}", "\u{264}\u{10D70}"),
        (
            "\u{A7CF}\u{16EBB}",
            "\u{A7CF}\u{16EBB}",
            "\u{A7CF}\u{16EBB}",
        ),
        (
            "\u{A7CE}\u{16EA0}",
            "\u{A7CE}\u{16EA0}",
            "\u{A7CE}\u{16EA0}",
        ),
        // Above U+FFFF, and back.
        ("a\u{10428}b", "A\u{10400}B", "a\u{10428}b"),
        ("A\u{10400}B", "A\u{10400}B", "a\u{10428}b"),
    ] {
        assert_eq!(change(ScalarFn::Upper, text), upper, "upper of {text:?}");
        assert_eq!(change(ScalarFn::Lower, text), lower, "lower of {text:?}");
    }
}

/// The evaluator asks the standard library to change the case of no text. The two
/// calls that remain spell the name of an operator or a function.
#[test]
fn no_library_changes_the_case_of_text() {
    let mut found = vec![];
    let mut files: Vec<_> = std::fs::read_dir(core_file(""))
        .expect("reading src/core")
        .map(|entry| entry.expect("an entry of src/core").path())
        .filter(|path| path.extension().is_some_and(|e| e == "rs"))
        .collect();
    files.sort();
    for path in files {
        let source = std::fs::read_to_string(&path).expect("reading a source of src/core");
        for line in source.lines().map(str::trim) {
            let code = line.split("//").next().unwrap_or_default();
            if ["case()", "case(&", "case)"]
                .iter()
                .any(|c| code.contains(c))
                && ["upper", "lower"].iter().any(|c| code.contains(c))
            {
                found.push(line.to_string());
            }
        }
    }
    assert_eq!(
        found,
        [
            "op.as_str().to_lowercase(),",
            "format!(\"{}({})\", func.as_str().to_lowercase(), args(xs))",
        ]
    );
}
