//! Phase 3126 — a drawn shape's dash and its fact id, as the server painter writes
//! them.

mod common;

use fuaran_rs::render::BindingSources;
use fuaran_rs::render::server::render_to_html;
use fuaran_rs::wire::decode_node;

fn render(json: &str) -> String {
    let node = decode_node(json).unwrap_or_else(|e| panic!("{json}: {e}"));
    render_to_html(&node, &BindingSources::default())
}

#[test]
fn a_shape_is_written_with_its_dash_and_its_escaped_fact_id() {
    let file = common::corpus_root().join("nodes/drawing-dash-and-fact.json");
    let html = render(std::fs::read_to_string(file).expect("fixture").trim());
    assert!(
        html.contains(r#" data-fuaran-mark="sales|Q1" data-fuaran-fact="fact-1""#),
        "{html}"
    );
    // Untrusted text: the quote, the angle bracket and the ampersand stay inside it.
    assert!(html.contains("&lt;a&amp;b&gt;"), "{html}");
    assert!(!html.contains("<a&b>"), "{html}");
    assert!(html.contains(r#" stroke-dasharray="6 2.5""#), "{html}");
    assert_eq!(html.matches("stroke-dasharray").count(), 1, "{html}");
}

#[test]
fn a_list_that_is_not_a_dash_leaves_the_stroke_whole() {
    for dash in ["[]", "[0]", "[4,-1]", "[1,1,1,1,1,1,1,1,1]"] {
        let html = render(&format!(
            r#"{{"id":"d","kind":{{"$type":"Drawing","shapes":[{{"$type":"Line","style":{{"stroke":{{"$type":"Static","value":"red"}},"strokeDash":{dash}}},"x1":0,"x2":9,"y1":0,"y2":0}}],"style":{{}},"viewBox":{{"height":9,"minX":0,"minY":0,"width":9}}}}}}"#
        ));
        assert!(html.contains(r#"stroke="red""#), "{dash}: {html}");
        assert!(!html.contains("stroke-dasharray"), "{dash}: {html}");
    }
}
