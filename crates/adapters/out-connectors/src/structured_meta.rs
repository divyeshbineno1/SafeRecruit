//! In-house structured-meta extraction: JSON-LD (schema.org Person) + OpenGraph + Twitter-Card ->
//! `(field_key, value)` pairs in a FIXED, deterministic order. SYNChronous (scraper's NonAtomic
//! tendrils are `!Send`, so nothing is held across an `.await`); returns only owned `String`s, so no
//! html5ever/scraper type ever crosses the boundary.

use scraper::{Html, Selector};
use serde_json::Value;

/// Extract structured metadata from an HTML string. Never returns a silent error: a single
/// unparseable block is skipped, not fatal.
#[must_use]
pub(crate) fn extract(html: &str) -> Vec<(String, String)> {
    let doc = Html::parse_document(html);
    let mut out = Vec::new();
    out.extend(json_ld_person(&doc));
    out.extend(open_graph(&doc));
    out.extend(twitter_card(&doc));
    out
}

fn json_ld_person(doc: &Html) -> Vec<(String, String)> {
    let sel = Selector::parse(r#"script[type="application/ld+json"]"#).expect("static selector");
    let mut out = Vec::new();
    for el in doc.select(&sel) {
        let raw: String = el.text().collect();
        let Ok(v) = serde_json::from_str::<Value>(&raw) else {
            continue;
        };
        for node in json_ld_nodes(&v) {
            if !is_type(node, "Person") {
                continue;
            }
            push_str(&mut out, "name", node.get("name"));
            push_str(&mut out, "jobTitle", node.get("jobTitle"));
            push_named(&mut out, "worksFor", node.get("worksFor"));
            push_named(&mut out, "alumniOf", node.get("alumniOf"));
        }
    }
    out
}

fn json_ld_nodes(v: &Value) -> Vec<&Value> {
    match v {
        Value::Array(a) => a.iter().collect(),
        Value::Object(o) => match o.get("@graph") {
            Some(Value::Array(a)) => a.iter().collect(),
            _ => vec![v],
        },
        _ => vec![],
    }
}

fn is_type(n: &Value, t: &str) -> bool {
    match n.get("@type") {
        Some(Value::String(s)) => s == t,
        Some(Value::Array(a)) => a.iter().any(|x| x.as_str() == Some(t)),
        _ => false,
    }
}

fn push_str(out: &mut Vec<(String, String)>, k: &str, v: Option<&Value>) {
    if let Some(Value::String(s)) = v
        && !s.is_empty()
    {
        out.push((k.into(), s.clone()));
    }
}

fn push_named(out: &mut Vec<(String, String)>, k: &str, v: Option<&Value>) {
    let field = format!("{k}.name");
    match v {
        Some(Value::String(s)) if !s.is_empty() => out.push((field, s.clone())),
        Some(Value::Object(o)) => {
            if let Some(Value::String(s)) = o.get("name")
                && !s.is_empty()
            {
                out.push((field, s.clone()));
            }
        }
        Some(Value::Array(a)) => {
            for e in a {
                if let Some(Value::String(s)) = e.get("name")
                    && !s.is_empty()
                {
                    out.push((field.clone(), s.clone()));
                }
            }
        }
        _ => {}
    }
}

fn open_graph(doc: &Html) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for prop in ["og:title", "og:description", "og:image"] {
        let sel = Selector::parse(&format!(r#"meta[property="{prop}"]"#)).expect("static selector");
        if let Some(c) = doc.select(&sel).next().and_then(|e| e.attr("content"))
            && !c.is_empty()
        {
            out.push((prop.to_string(), c.to_string()));
        }
    }
    out
}

fn twitter_card(doc: &Html) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for name in ["twitter:card", "twitter:title"] {
        let sel = Selector::parse(&format!(r#"meta[name="{name}"]"#)).expect("static selector");
        if let Some(c) = doc.select(&sel).next().and_then(|e| e.attr("content"))
            && !c.is_empty()
        {
            out.push((name.to_string(), c.to_string()));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_json_ld_og_twitter_in_order() {
        let html = r#"<html><head>
          <script type="application/ld+json">
          {"@type":"Person","name":"Ada Lovelace","jobTitle":"Mathematician",
           "worksFor":{"@type":"Organization","name":"Analytical Engine Co"},
           "alumniOf":{"name":"University of London"}}
          </script>
          <meta property="og:title" content="Ada Lovelace — Profile">
          <meta property="og:description" content="Pioneer of computing">
          <meta name="twitter:card" content="summary">
        </head><body></body></html>"#;
        let got = extract(html);
        assert_eq!(
            got,
            vec![
                ("name".into(), "Ada Lovelace".into()),
                ("jobTitle".into(), "Mathematician".into()),
                ("worksFor.name".into(), "Analytical Engine Co".into()),
                ("alumniOf.name".into(), "University of London".into()),
                ("og:title".into(), "Ada Lovelace — Profile".into()),
                ("og:description".into(), "Pioneer of computing".into()),
                ("twitter:card".into(), "summary".into()),
            ]
        );
    }

    #[test]
    fn malformed_json_ld_is_skipped_not_fatal() {
        let html = r#"<script type="application/ld+json">{ not json </script>
                      <meta property="og:title" content="Still Works">"#;
        assert_eq!(
            extract(html),
            vec![("og:title".into(), "Still Works".into())]
        );
    }
}
