//! Upper and lower case from the reference's fixed table, one character to one
//! character: no answer depends on a neighbour, a locale or this toolchain's
//! Unicode data.
//!
//! `unicode/case-mapping.json` is a byte-for-byte copy of the table the reference
//! released, and `unicode/pin.json` beside it gives its checksum. [`case_table`]
//! holds the same pairs as runs and is generated from the copy, so nothing is
//! parsed at run time and the text of the table stays out of the binaries.
//! `tests/text_case.rs` generates it, and holds it to the copy.

use super::case_table::{self, Run};

/// One direction of the table, with every ASCII character's answer read out.
struct CaseMap {
    ascii: [u8; 0x80],
    runs: &'static [Run],
}

static UPPER: CaseMap = CaseMap::new(&case_table::UPPER);
static LOWER: CaseMap = CaseMap::new(&case_table::LOWER);

pub fn upper(s: &str) -> String {
    UPPER.text(s)
}

pub fn lower(s: &str) -> String {
    LOWER.text(s)
}

/// The code point `cp` maps to: itself where no run holds it.
const fn moved(runs: &[Run], cp: u32) -> u32 {
    let (mut lo, mut hi) = (0, runs.len());
    while lo < hi {
        let mid = (lo + hi) / 2;
        let (first, last, step, delta) = runs[mid];
        if cp < first {
            hi = mid;
        } else if cp > last {
            lo = mid + 1;
        } else if (cp - first) % step == 0 {
            return cp.wrapping_add_signed(delta);
        } else {
            return cp;
        }
    }
    cp
}

impl CaseMap {
    const fn new(runs: &'static [Run]) -> Self {
        let mut ascii = [0; 0x80];
        let mut c = 0;
        while c < ascii.len() {
            ascii[c] = moved(runs, c as u32) as u8;
            c += 1;
        }
        CaseMap { ascii, runs }
    }

    fn text(&self, s: &str) -> String {
        let mut out = String::with_capacity(s.len());
        for c in s.chars() {
            out.push(match self.ascii.get(c as usize) {
                Some(&to) => to as char,
                None => char::from_u32(moved(self.runs, c as u32)).unwrap_or(c),
            });
        }
        out
    }
}
