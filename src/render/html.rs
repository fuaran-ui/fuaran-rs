//! A tiny string-HTML builder + the escaping floor. The server renderer emits
//! HTML *strings* — no DOM, no template engine — and this module is the single
//! seam where a string becomes HTML. Attribute *values* escape here; attribute
//! *keys* are renderer-controlled (the class vocabulary, `data-*` markers,
//! ARIA keys) — untrusted seams (URLs) are filtered upstream by
//! [`super::sanitize`] before they reach this module.

use std::fmt::Write as _;

/// An attribute value: a string, a bare boolean attribute, or omitted.
#[derive(Debug, Clone)]
pub enum AttrVal {
    Str(String),
    /// `true` → the bare attribute (`disabled`); `false` → omitted entirely.
    Flag(bool),
}

impl From<&str> for AttrVal {
    fn from(v: &str) -> Self {
        AttrVal::Str(v.to_string())
    }
}

impl From<String> for AttrVal {
    fn from(v: String) -> Self {
        AttrVal::Str(v)
    }
}

impl From<bool> for AttrVal {
    fn from(v: bool) -> Self {
        AttrVal::Flag(v)
    }
}

impl From<i64> for AttrVal {
    fn from(v: i64) -> Self {
        AttrVal::Str(v.to_string())
    }
}

/// An attribute pair.
pub type Attr = (&'static str, AttrVal);

/// Append HTML-escaped *text* content (`&`, `<`, `>`) directly into `out` in a
/// single byte-slice pass.
pub fn push_escaped_text(out: &mut String, value: &str) {
    let bytes = value.as_bytes();
    let mut last = 0;
    for (i, &b) in bytes.iter().enumerate() {
        let esc = match b {
            b'&' => "&amp;",
            b'<' => "&lt;",
            b'>' => "&gt;",
            _ => continue,
        };
        if last < i {
            out.push_str(&value[last..i]);
        }
        out.push_str(esc);
        last = i + 1;
    }
    if last == 0 {
        out.push_str(value);
    } else if last < bytes.len() {
        out.push_str(&value[last..]);
    }
}

/// Shared single-pass 5-character escaper (`&`, `<`, `>`, `"`, `'`),
/// parameterised on the single-quote entity (`&#x27;`, `&#39;`, or `&apos;`) so
/// every parity-locked emitter keeps its exact entity spelling.
pub(crate) fn push_escaped_five(out: &mut String, value: &str, apos_entity: &'static str) {
    let bytes = value.as_bytes();
    let mut last = 0;
    for (i, &b) in bytes.iter().enumerate() {
        let esc = match b {
            b'&' => "&amp;",
            b'<' => "&lt;",
            b'>' => "&gt;",
            b'"' => "&quot;",
            b'\'' => apos_entity,
            _ => continue,
        };
        if last < i {
            out.push_str(&value[last..i]);
        }
        out.push_str(esc);
        last = i + 1;
    }
    if last == 0 {
        out.push_str(value);
    } else if last < bytes.len() {
        out.push_str(&value[last..]);
    }
}

/// Append an HTML double-quoted *attribute* value directly into `out` in a
/// single byte-slice pass.
pub fn push_escaped_attr(out: &mut String, value: &str) {
    push_escaped_five(out, value, "&#x27;");
}

/// Escape a string for HTML *text* content.
pub fn escape_text(value: &str) -> String {
    if !value
        .as_bytes()
        .iter()
        .any(|&b| matches!(b, b'&' | b'<' | b'>'))
    {
        return value.to_string();
    }
    let mut out = String::with_capacity(value.len() + 16);
    push_escaped_text(&mut out, value);
    out
}

/// Escape a string for an HTML double-quoted *attribute* value.
pub fn escape_attr(value: &str) -> String {
    if !value
        .as_bytes()
        .iter()
        .any(|&b| matches!(b, b'&' | b'<' | b'>' | b'"' | b'\''))
    {
        return value.to_string();
    }
    let mut out = String::with_capacity(value.len() + 16);
    push_escaped_attr(&mut out, value);
    out
}

/// Append attribute pairs directly into `out` without allocating an
/// intermediate attribute string.
pub fn push_attrs(out: &mut String, attrs: &[Attr]) {
    for (name, value) in attrs {
        match value {
            AttrVal::Flag(false) => {}
            AttrVal::Flag(true) => {
                out.push(' ');
                out.push_str(name);
            }
            AttrVal::Str(v) => {
                out.push(' ');
                out.push_str(name);
                out.push_str("=\"");
                push_escaped_attr(out, v);
                out.push('"');
            }
        }
    }
}

/// Append `<tag...attrs...>` directly into `out`.
pub fn push_open_tag(out: &mut String, tag: &str, attrs: &[Attr]) {
    out.push('<');
    out.push_str(tag);
    push_attrs(out, attrs);
    out.push('>');
}

/// Append `</tag>` directly into `out`.
pub fn push_close_tag(out: &mut String, tag: &str) {
    out.push_str("</");
    out.push_str(tag);
    out.push('>');
}

/// Append a non-void element with pre-escaped / pre-rendered `inner` HTML into `out`.
pub fn push_raw_el(out: &mut String, tag: &str, attrs: &[Attr], inner: &str) {
    push_open_tag(out, tag, attrs);
    out.push_str(inner);
    push_close_tag(out, tag);
}

/// Append a void element (`<tag...attrs... />`) into `out`.
pub fn push_void_el(out: &mut String, tag: &str, attrs: &[Attr]) {
    out.push('<');
    out.push_str(tag);
    push_attrs(out, attrs);
    out.push_str(" />");
}

/// Append an element whose only child is escaped text content into `out`.
pub fn push_text_el(out: &mut String, tag: &str, attrs: &[Attr], text: &str) {
    push_open_tag(out, tag, attrs);
    push_escaped_text(out, text);
    push_close_tag(out, tag);
}

/// Render a non-void element with pre-escaped / pre-rendered `inner` HTML.
pub fn el(tag: &str, attrs: &[Attr], inner: &str) -> String {
    let mut out = String::with_capacity(tag.len() * 2 + inner.len() + attrs.len() * 24 + 5);
    push_raw_el(&mut out, tag, attrs, inner);
    out
}

/// Render a void element (`input` / `img` / …) — self-closing, no children.
pub fn void_el(tag: &str, attrs: &[Attr]) -> String {
    let mut out = String::with_capacity(tag.len() + attrs.len() * 24 + 4);
    push_void_el(&mut out, tag, attrs);
    out
}

/// Render an element whose only child is escaped text content.
pub fn text_el(tag: &str, attrs: &[Attr], text: &str) -> String {
    let mut out = String::with_capacity(tag.len() * 2 + text.len() + attrs.len() * 24 + 5);
    push_text_el(&mut out, tag, attrs, text);
    out
}

/// Emit every UTF-16 code unit of the string as a decimal HTML entity
/// (`&#78;`) — the protected-link emission. Code-unit iteration (not code
/// points) matches the sibling hosts' per-char encode exactly, keeping the
/// emissions byte-identical across hosts.
pub fn entity_encode(value: &str) -> String {
    let mut out = String::with_capacity(value.len() * 6);
    for u in value.encode_utf16() {
        let _ = write!(out, "&#{u};");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn single_pass_escaping_preserves_exact_entity_spellings_and_non_ascii() {
        assert_eq!(escape_text(""), "");
        assert_eq!(
            escape_text("plain ascii — café 🚀"),
            "plain ascii — café 🚀"
        );
        assert_eq!(
            escape_text("&<tag attr=\"x\" 'y'>&"),
            "&amp;&lt;tag attr=\"x\" 'y'&gt;&amp;"
        );

        assert_eq!(escape_attr(""), "");
        assert_eq!(escape_attr("plain-class"), "plain-class");
        assert_eq!(
            escape_attr("a&b<c>d\"e'f — 🚀"),
            "a&amp;b&lt;c&gt;d&quot;e&#x27;f — 🚀"
        );

        let mut svg = String::new();
        push_escaped_five(&mut svg, "x'y\"z&<>", "&#39;");
        assert_eq!(svg, "x&#39;y&quot;z&amp;&lt;&gt;");

        let mut tbl = String::new();
        push_escaped_five(&mut tbl, "x'y\"z&<>", "&apos;");
        assert_eq!(tbl, "x&apos;y&quot;z&amp;&lt;&gt;");

        assert_eq!(entity_encode("a@b"), "&#97;&#64;&#98;");
    }
}
