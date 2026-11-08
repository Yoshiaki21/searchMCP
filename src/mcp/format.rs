//! LLM向けのテキスト整形。notices は結果の前に付け、warnings は含めない（指示書 6.6節）

use std::fmt::Write;

use crate::providers::{FetchOutcome, ProviderMessage, SearchOutcome};

fn notices(out: &mut String, notices: &[ProviderMessage]) {
    for n in notices {
        // details は構造が保証されないので渡さない
        let _ = writeln!(out, "[Notice] {}", n.message.trim());
    }
    if !notices.is_empty() {
        out.push('\n');
    }
}

pub fn search(o: &SearchOutcome) -> String {
    let mut s = String::new();
    notices(&mut s, &o.notices);
    if o.hits.is_empty() {
        s.push_str("No results found.");
        return s;
    }
    for (i, h) in o.hits.iter().enumerate() {
        let _ = writeln!(
            s,
            "{}. {}",
            i + 1,
            h.title.as_deref().unwrap_or("(untitled)")
        );
        let _ = writeln!(s, "URL: {}", h.url);
        if let Some(d) = &h.published_date {
            let _ = writeln!(s, "Published: {d}");
        }
        if !h.excerpt.is_empty() {
            let _ = writeln!(s, "{}", h.excerpt);
        }
        s.push('\n');
    }
    s.trim_end().to_string()
}

pub fn fetch(o: &FetchOutcome) -> String {
    let mut s = String::new();
    notices(&mut s, &o.notices);
    for (url, page) in &o.pages {
        let _ = writeln!(s, "## {url}");
        match page {
            Ok(p) => {
                if let Some(t) = &p.title {
                    let _ = writeln!(s, "Title: {t}");
                }
                if let Some(d) = &p.published_date {
                    let _ = writeln!(s, "Published: {d}");
                }
                let _ = writeln!(s, "\n{}", p.text);
            }
            Err(reason) => {
                let _ = writeln!(s, "Error: could not fetch this page ({reason}).");
            }
        }
        s.push('\n');
    }
    s.trim_end().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::SearchHit;

    #[test]
    fn notices_are_included_and_warnings_are_not() {
        let o = SearchOutcome {
            hits: vec![SearchHit {
                title: Some("T".into()),
                url: "https://a.com".into(),
                published_date: None,
                excerpt: "ex".into(),
            }],
            actual_cost: None,
            warnings: vec![ProviderMessage {
                code: "IGNORED_FIELD".into(),
                path: Some("startCrawlDate".into()),
                message: "WARNING-TEXT".into(),
                details: None,
            }],
            notices: vec![ProviderMessage {
                code: "RESTRICTIONS_RELAXED".into(),
                path: None,
                message: "Restrictions were relaxed".into(),
                details: Some(serde_json::json!({"secret": "DETAILS"})),
            }],
            raw_body: String::new(),
        };
        let s = search(&o);
        assert!(s.starts_with("[Notice] Restrictions were relaxed"));
        assert!(s.contains("1. T\nURL: https://a.com\nex"));
        assert!(!s.contains("WARNING-TEXT"));
        assert!(!s.contains("DETAILS"));
    }
}
