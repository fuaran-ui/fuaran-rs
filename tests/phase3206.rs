//! Phase 3206 — a narrow screen keeps the layout the author declared.
//!
//! The reference stylesheet's narrow-screen rules cannot read a grid's
//! template, so a grid states beside `fuaran-layout-grid` whether its template
//! was declared or comes from a count of one, and a masonry of one says so:
//! the same classes every host emits, on headed and unheaded boxes alike.

use fuaran_rs::render::BindingSources;
use fuaran_rs::render::server::render_to_html;
use fuaran_rs::wire::decode_node;

const FACTS: [&str; 3] = [
    "fuaran-layout-grid-declared",
    "fuaran-layout-grid-single",
    "fuaran-layout-masonry-single",
];

fn render(layout: &str, heading: Option<&str>) -> String {
    let heading = heading
        .map(|h| format!(r#","heading":"{h}""#))
        .unwrap_or_default();
    let json = format!(
        r#"{{"id":"b","kind":{{"$type":"Box","children":[{{"id":"c","kind":{{"$type":"Markdown","text":"cell"}}}}],"layout":{layout}{heading},"role":"Group"}}}}"#
    );
    let node = decode_node(&json).unwrap_or_else(|e| panic!("{layout}: {e}"));
    render_to_html(&node, &BindingSources::default())
}

fn facts(html: &str) -> usize {
    FACTS.iter().filter(|f| html.contains(*f)).count()
}

#[test]
fn a_grid_and_a_masonry_state_their_narrow_screen_fact() {
    let cases = [
        (
            r#"{"$type":"Grid","cols":3,"templateColumns":"200px 1fr 200px"}"#,
            None,
            r#"class="fuaran-box-group fuaran-layout-grid fuaran-layout-grid-declared""#,
        ),
        (
            r#"{"$type":"Grid","cols":3,"templateColumns":"repeat(auto-fit, minmax(150px, 1fr))"}"#,
            Some("H"),
            r#"class="fuaran-card-body fuaran-layout-grid fuaran-layout-grid-declared""#,
        ),
        (
            r#"{"$type":"Grid","cols":2,"templateColumns":"1fr;background:url(https://collector.example/x)"}"#,
            None,
            r#"class="fuaran-box-group fuaran-layout-grid fuaran-layout-grid-declared""#,
        ),
        (
            r#"{"$type":"Grid","cols":1}"#,
            None,
            r#"class="fuaran-box-group fuaran-layout-grid fuaran-layout-grid-single""#,
        ),
        (
            r#"{"$type":"Masonry","cols":1}"#,
            None,
            r#"class="fuaran-box-group fuaran-layout-masonry fuaran-layout-masonry-single""#,
        ),
    ];
    for (layout, heading, want) in cases {
        let html = render(layout, heading);
        assert!(html.contains(want), "{layout}: want {want} in {html}");
        assert_eq!(facts(&html), 1, "{layout}: exactly one fact in {html}");
    }
}

#[test]
fn a_count_above_one_states_no_fact() {
    for layout in [
        r#"{"$type":"Grid","cols":2}"#,
        r#"{"$type":"Grid","cols":3}"#,
        r#"{"$type":"Masonry","cols":3}"#,
    ] {
        let html = render(layout, None);
        assert_eq!(facts(&html), 0, "{layout}: {html}");
    }
}
