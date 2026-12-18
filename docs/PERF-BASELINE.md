# Performance baseline — seeds, render, diff, transform

The before-baseline for the four paths a later optimisation is expected to touch: state seeding
(`src/render/seeds.rs`), the server renderer (`src/render/server.rs`), the structural tree diff
(`src/diff/mod.rs`) and the Transform evaluator (`src/core/transform.rs`, published as
`transform`). Recorded by Phase 3058 so that a change to any of them quotes a figure measured the
same way before and after, rather than a claim.

## How it is measured

```powershell
cargo bench --bench render_and_transform -- --iterations 200 --warmup 20
cargo bench --bench render_and_transform -- --smoke   # every check, one timed iteration
```

`benches/render_and_transform.rs` is a plain `main` (`harness = false`) over the standard library's
monotonic clock: no harness crate, so the crate keeps its no-third-party-dependency posture. It
runs under the bench profile, which inherits the release profile (`opt-level = "s"`, LTO), so the
figures describe the build a native consumer links, not a speed-tuned one.

| leg | what one iteration does |
|---|---|
| `seeds.with_state_seeds` | `render::with_state_seeds` over a 601-node dashboard (200 cards, each a heading and a metric whose `State` binding declares a default), against empty sources |
| `render.render_to_html` | `render::render_to_html` of that dashboard against its seeded sources |
| `diff.diff` | `diff::diff` from that dashboard to its twin with every tenth metric relabelled |
| `transform.filter` | `amount >= 50` over a 2,000-row, four-column table |
| `transform.sort` | the same table sorted by `amount` descending, then `key` ascending |
| `transform.join_2k_x_2k` | an inner join of that table with a 2,000-row table on a unique key |
| `transform.pivot` | `region` x `month` (4 x 12), summing `amount` |

Every fixture is generated from integer arithmetic, with no clock and no random source. Before any
leg is timed its result is checked against a figure computed independently of the function under
measurement: one seed per card; one metric value and one node id per node in the HTML; a diff of
two ops per relabelled metric (it replaces the leaf metric under its own card, never the root)
that replays to the edited tree; the filter's row count; the sort's order and first value; exactly
one join match per left row and the sum of the joined rates; four pivot rows that keep the grand
total. Every timed iteration must then reproduce the first iteration's checksum, so a leg whose
work changed fails the run rather than reporting a figure for different work.

Two names in the phase that asked for this differ from the crate: the diff entry point is
`diff::diff` (there is no `diff_trees`), and the evaluator's module `core::transform` is private
and reached through its published face, `transform::eval_pipeline`.

## The before-baseline (2026-12-18)

Tree `ec5bf75`, rustc 1.97.0, Windows x64, 16 logical cores, 200 timed iterations after 20 warm-up:

| leg | median_us | min_us | max_us |
|---|---:|---:|---:|
| `seeds.with_state_seeds` | 3710.2 | 3090.6 | 8675.9 |
| `render.render_to_html` | 4861.0 | 4498.3 | 6795.0 |
| `diff.diff` | 6831.9 | 6587.9 | 9307.1 |
| `transform.filter` | 450.8 | 438.2 | 569.3 |
| `transform.sort` | 834.9 | 808.1 | 1218.0 |
| `transform.join_2k_x_2k` | 21111.0 | 20230.0 | 22966.4 |
| `transform.pivot` | 20811.2 | 20182.5 | 24830.6 |

**Conditions.** The machine is shared by concurrent sessions. This reading was taken in a window
(21:40:08Z to 21:40:28Z) with no other build, test, compiler or browser process running at its
start or end; a Windows Disk Cleanup process seen three minutes earlier had exited by the window's
end, and whether it overlapped the window is not known. Two runs taken minutes earlier, with other
sessions' builds and tests seen running straight after them, read every median between 18% and
121% higher (`diff.diff` 15082.0, `transform.join_2k_x_2k` 40184.3), with maxima up to 16 times
their medians. A median close to its
minimum, as in every row above, is the sign of an undisturbed run; compare a change against this
table only from a run that shows the same, and prefer a same-session before/after pair.

What the table already says, for whoever reads it next: seeding a 601-node tree costs most of a
render of it, and the join and the pivot are each about 46 times the filter over the same rows.
