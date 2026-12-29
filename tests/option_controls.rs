//! What a page's option-bearing controls, ratings and sliders offer a reader (Phase 3312):
//! an option's label resolved as text, the held option marked, a rating's radios readable.

use fuaran_rs::render::{BindingSources, render_to_html};
use fuaran_rs::wire::decode_node;

fn render(json: &str) -> String {
    let node = decode_node(json).unwrap_or_else(|e| panic!("{e:?}\n{json}"));
    render_to_html(&node, &BindingSources::default())
}

fn form(kind: &str, more: &str) -> String {
    render(&format!(
        r#"{{"id":"n","kind":{{"$type":"Form","fields":[{{"id":"f","kind":{kind},"label":"F"{more}}}],"onSubmit":{{"$type":"Chain","ops":[]}},"submitLabel":"Go"}}}}"#
    ))
}

fn filters(kind: &str) -> String {
    render(&format!(
        r#"{{"id":"n","kind":{{"$type":"Filters","items":[{{"name":"f","label":"F","kind":{kind}}}]}}}}"#
    ))
}

fn select(more: &str) -> String {
    render(&format!(
        r#"{{"id":"n","kind":{{"$type":"Select","label":"L",{more}}}}}"#
    ))
}

const LETTERS: &str = r#"{"$type":"Static","value":[{"label":"Ay","value":"a"},{"label":"Bee","value":"b"},{"label":"Cee","value":"c"}]}"#;

/// Every control that offers a list, drawn over `source`.
fn every_list(source: &str) -> Vec<(String, String)> {
    let mut drawn = vec![(
        "Select".to_string(),
        select(&format!(
            r#""source":{source},"value":{{"$type":"Static","value":"b"}}"#
        )),
    )];
    for kind in [
        format!(r#"{{"$type":"Choice","options":{source}}}"#),
        format!(r#"{{"$type":"SegmentedChoice","options":{source},"orientation":"Horizontal"}}"#),
        format!(r#"{{"$type":"SegmentedChoice","options":{source},"orientation":"Vertical"}}"#),
        format!(r#"{{"$type":"Combobox","options":{source}}}"#),
        format!(r#"{{"$type":"Tokens","suggestions":{source}}}"#),
    ] {
        drawn.push((format!("form {kind}"), form(&kind, "")));
        drawn.push((format!("filter {kind}"), filters(&kind)));
    }
    drawn
}

fn state(items: &str) -> String {
    format!(r#"{{"$type":"State","key":"o","defaultValue":{items}}}"#)
}

#[test]
fn an_option_held_in_the_pages_state_shows_its_label_as_text() {
    for (label, shown) in [
        (r#""Ay <1>""#, "Ay &lt;1&gt;"),
        (r#"{"$type":"I18n","key":"greeting"}"#, "[i18n:greeting]"),
        (
            r#"{"$type":"Bound","binding":{"$type":"State","key":"l","defaultValue":"Seeded"}}"#,
            "Seeded",
        ),
        (
            r#"{"$type":"Bound","binding":{"$type":"Static","value":"Fixed"}}"#,
            "Fixed",
        ),
        (
            r#"{"$type":"Bound","binding":{"$type":"State","key":"none"}}"#,
            "",
        ),
    ] {
        let items = format!(r#"[{{"label":{label},"value":"raw"}},{{"label":"Bee","value":"b"}}]"#);
        for (control, html) in every_list(&state(&items)) {
            let said = html.contains(&format!(">{shown}</option>"))
                || html.contains(&format!(">{shown}</button>"))
                || html.contains(&format!(">{shown}</label>"));
            assert!(said, "{control} with the label {label}: {html}");
            assert!(!html.contains(">raw<"), "{control}: {html}");
        }
    }
}

#[test]
fn a_state_list_holding_an_item_that_is_no_option_offers_none() {
    for bad in [
        r#"{"label":5,"value":"raw"}"#,
        r#"{"label":null,"value":"raw"}"#,
        r#"{"label":{"$type":"Bound"},"value":"raw"}"#,
        r#"{"value":"raw"}"#,
        r#"{"label":"Ay","value":1}"#,
    ] {
        for (control, html) in
            every_list(&state(&format!(r#"[{bad},{{"label":"Bee","value":"b"}}]"#)))
        {
            assert!(
                !html.contains("raw") && !html.contains("Bee"),
                "{control} with {bad}: {html}"
            );
        }
    }
}

#[test]
fn an_option_whose_value_is_the_placeholders_word_is_an_option() {
    let source = r#"{"$type":"Static","value":[{"label":"Real","value":"<opaque>"}]}"#;
    for (control, html) in every_list(source) {
        assert!(html.contains(">Real<"), "{control}: {html}");
    }
    for (control, html) in every_list(r#"{"$type":"Static","value":"<opaque>"}"#) {
        assert!(!html.contains("opaque"), "{control}: {html}");
    }
}

/// A `span` is no void element: written `<span … />` it stays open, and whatever follows a
/// star is inside an element hidden from assistive technology.
#[test]
fn a_ratings_radios_stand_beside_its_stars_and_not_inside_them() {
    let rating =
        r#"{"$type":"Rating","max":3,"value":{"$type":"State","key":"r","defaultValue":2}}"#;
    for html in [form(rating, ""), filters(rating)] {
        assert_eq!(html.matches(r#"aria-hidden="true"></span>"#).count(), 3);
        assert_eq!(
            html.matches("<span").count(),
            html.matches("</span>").count()
        );
        for (at, checked) in [(1, ""), (2, " checked"), (3, "")] {
            let choice = format!(
                r#"<label class="fuaran-rating-choice"><input type="radio" name="f" value="{at}"{checked} /><span class="fuaran-rating-choice-label">{at} out of 3</span></label>"#
            );
            assert!(html.contains(&choice), "{html}");
        }
    }
    let fixed = form(
        r#"{"$type":"Rating","max":3,"value":{"$type":"Static","value":2.5}}"#,
        "",
    );
    assert_eq!(
        fixed.matches("<span").count(),
        fixed.matches("</span>").count()
    );
    assert!(
        fixed.contains(r#"role="img" aria-label="2.5 out of 3""#),
        "{fixed}"
    );
}

#[test]
fn a_filters_rating_can_be_given_whatever_its_value_reads() {
    let html = filters(
        r#"{"$type":"Rating","max":2,"allowHalf":true,"value":{"$type":"Static","value":1.5}}"#,
    );
    assert_eq!(html.matches(r#"type="radio""#).count(), 4, "{html}");
    assert!(html.contains(r#"value="1.5" checked"#), "{html}");
    assert!(html.contains(r#"data-filter-name="f""#), "{html}");
    assert!(!html.contains(r#"role="img""#), "{html}");
}

#[test]
fn a_required_slider_says_so() {
    let slider = r#"{"$type":"Slider","min":0,"max":5}"#;
    assert!(form(slider, r#","required":true"#).contains(r#"type="range" required"#));
    assert!(!form(slider, "").contains("required"));
}

#[test]
fn a_select_marks_the_options_it_holds() {
    let a = r#"<option value="a">Ay</option>"#;
    let b = r#"<option value="b" selected>Bee</option>"#;
    let c = r#"<option value="c" selected>Cee</option>"#;
    for binding in [
        r#"{"$type":"Static","value":["c","b"]}"#,
        r#"{"$type":"State","key":"v","defaultValue":["c","b"]}"#,
    ] {
        let html = select(&format!(
            r#""source":{LETTERS},"multiple":true,"values":{binding}"#
        ));
        assert!(html.contains(&format!("{a}{b}{c}")), "{html}");
    }
    for binding in [
        r#"{"$type":"Static","value":"b"}"#,
        r#"{"$type":"State","key":"v","defaultValue":"b"}"#,
    ] {
        let html = select(&format!(
            r#""source":{LETTERS},"placeholder":"Pick","value":{binding}"#
        ));
        assert!(html.contains(b), "{html}");
        assert_eq!(html.matches(" selected").count(), 1, "{html}");
    }
}

#[test]
fn a_choice_marks_the_option_it_holds_and_the_dash_when_it_holds_none() {
    let choice = |value: &str| {
        format!(
            r#"{{"$type":"Choice","options":{LETTERS},"value":{{"$type":"Static","value":{value}}}}}"#
        )
    };
    for (value, marked) in [
        (r#""b""#, r#"<option value="b" selected>Bee</option>"#),
        ("null", r#"<option value="" selected>—</option>"#),
        (r#""""#, r#"<option value="" selected>—</option>"#),
    ] {
        for html in [form(&choice(value), ""), filters(&choice(value))] {
            assert!(html.contains(marked), "{value}: {html}");
            assert_eq!(html.matches(" selected").count(), 1, "{value}: {html}");
        }
    }
}
