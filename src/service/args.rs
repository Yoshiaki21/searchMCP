//! ツール引数の正規化・検証（LLMが渡した値を上限や形式に合わせる）

use serde::{Deserialize, Serialize};

use super::ToolError;
use crate::providers::{FetchRequest, ProviderConfig, SearchMode, SearchRequest};

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SearchArgs {
    pub query: String,
    pub num_results: Option<u32>,
    pub include_domains: Option<Vec<String>>,
    pub exclude_domains: Option<Vec<String>>,
    pub start_published_date: Option<String>,
    pub end_published_date: Option<String>,
    pub max_age_hours: Option<u32>,
    pub additional_queries: Option<Vec<String>>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FetchArgs {
    pub urls: Vec<String>,
    pub max_chars: Option<u32>,
    pub max_age_hours: Option<u32>,
}

const MAX_DOMAINS: usize = 20;
const MAX_QUERY_CHARS: usize = 2000;

fn normalize_domains(v: Option<Vec<String>>) -> Result<Vec<String>, ToolError> {
    let v: Vec<String> = v
        .unwrap_or_default()
        .into_iter()
        .map(|d| {
            let d = d.trim();
            let d = d
                .strip_prefix("https://")
                .or_else(|| d.strip_prefix("http://"))
                .unwrap_or(d);
            d.trim_end_matches('/').to_string()
        })
        .filter(|d| !d.is_empty())
        .collect();
    if v.len() > MAX_DOMAINS {
        return Err(ToolError(format!(
            "Too many domains (max {MAX_DOMAINS}). Fix the arguments before retrying."
        )));
    }
    Ok(v)
}

fn normalize_date(v: Option<String>, field: &str) -> Result<Option<String>, ToolError> {
    let Some(s) = v.map(|s| s.trim().to_string()).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    let ok = chrono::NaiveDate::parse_from_str(&s, "%Y-%m-%d").is_ok()
        || chrono::DateTime::parse_from_rfc3339(&s).is_ok();
    if ok {
        Ok(Some(s))
    } else {
        Err(ToolError(format!(
            "'{field}' must be a date like 2026-01-31 or an ISO 8601 date-time. Fix the arguments before retrying."
        )))
    }
}

pub fn normalize_search(
    mode: SearchMode,
    args: SearchArgs,
    cfg: &ProviderConfig,
) -> Result<SearchRequest, ToolError> {
    let query = args.query.trim().to_string();
    if query.is_empty() {
        return Err(ToolError("'query' must not be empty.".into()));
    }
    if query.chars().count() > MAX_QUERY_CHARS {
        return Err(ToolError(format!(
            "'query' is too long (max {MAX_QUERY_CHARS} characters)."
        )));
    }
    let max_results = cfg.max_results.max(1);
    let num_results = args
        .num_results
        .unwrap_or(cfg.default_results)
        .clamp(1, max_results);
    let max_age_hours = match mode {
        SearchMode::Fresh => Some(
            args.max_age_hours
                .unwrap_or(cfg.fresh_max_age_hours)
                .min(720),
        ),
        _ => None,
    };
    let additional_queries = match mode {
        SearchMode::Research => args
            .additional_queries
            .unwrap_or_default()
            .into_iter()
            .map(|q| q.trim().to_string())
            .filter(|q| !q.is_empty())
            .take(cfg.research_max_additional_queries as usize)
            .collect(),
        _ => vec![],
    };
    Ok(SearchRequest {
        mode: Some(mode),
        query,
        num_results,
        include_domains: normalize_domains(args.include_domains)?,
        exclude_domains: normalize_domains(args.exclude_domains)?,
        start_published_date: normalize_date(args.start_published_date, "start_published_date")?,
        end_published_date: normalize_date(args.end_published_date, "end_published_date")?,
        max_age_hours,
        additional_queries,
        max_chars_per_result: cfg.max_chars_per_result.max(1),
    })
}

pub fn normalize_fetch(args: FetchArgs, cfg: &ProviderConfig) -> Result<FetchRequest, ToolError> {
    let mut urls: Vec<String> = Vec::new();
    for u in args.urls {
        let u = u.trim().to_string();
        if u.is_empty() || urls.contains(&u) {
            continue;
        }
        match url::Url::parse(&u) {
            Ok(p) if p.scheme() == "http" || p.scheme() == "https" => urls.push(u),
            _ => {
                return Err(ToolError(format!(
                    "'{u}' is not a valid http(s) URL. Fix the arguments before retrying."
                )));
            }
        }
    }
    if urls.is_empty() {
        return Err(ToolError("'urls' must contain at least one URL.".into()));
    }
    let max_urls = cfg.fetch_max_urls.max(1) as usize;
    if urls.len() > max_urls {
        return Err(ToolError(format!(
            "Too many URLs (max {max_urls} per call). Split them into several calls."
        )));
    }
    let max_chars = args
        .max_chars
        .unwrap_or(cfg.fetch_default_chars)
        .clamp(1, cfg.fetch_max_chars.max(1));
    Ok(FetchRequest {
        urls,
        max_chars,
        max_age_hours: args.max_age_hours.map(|h| h.min(720)),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::ProviderConfig;

    #[test]
    fn search_args_are_clamped() {
        let cfg = ProviderConfig::default();
        let r = normalize_search(
            SearchMode::Standard,
            SearchArgs {
                query: "  q ".into(),
                num_results: Some(50),
                include_domains: Some(vec!["https://docs.rs/".into(), " ".into()]),
                max_age_hours: Some(5),
                ..Default::default()
            },
            &cfg,
        )
        .unwrap();
        assert_eq!(r.query, "q");
        assert_eq!(r.num_results, 10);
        assert_eq!(r.include_domains, vec!["docs.rs"]);
        assert_eq!(r.max_age_hours, None);

        let f = normalize_search(
            SearchMode::Fresh,
            SearchArgs {
                query: "q".into(),
                ..Default::default()
            },
            &cfg,
        )
        .unwrap();
        assert_eq!(f.num_results, 5);
        assert_eq!(f.max_age_hours, Some(24));
    }

    #[test]
    fn bad_search_args_are_rejected() {
        let cfg = ProviderConfig::default();
        let empty = SearchArgs {
            query: " ".into(),
            ..Default::default()
        };
        assert!(normalize_search(SearchMode::Standard, empty, &cfg).is_err());
        let bad_date = SearchArgs {
            query: "q".into(),
            start_published_date: Some("last week".into()),
            ..Default::default()
        };
        assert!(normalize_search(SearchMode::Standard, bad_date, &cfg).is_err());
    }

    #[test]
    fn fetch_args_are_validated() {
        let cfg = ProviderConfig::default();
        let r = normalize_fetch(
            FetchArgs {
                urls: vec!["https://a.com".into(), "https://a.com".into()],
                max_chars: Some(999_999),
                max_age_hours: None,
            },
            &cfg,
        )
        .unwrap();
        assert_eq!(r.urls.len(), 1);
        assert_eq!(r.max_chars, cfg.fetch_max_chars);
        assert!(
            normalize_fetch(
                FetchArgs {
                    urls: vec!["file:///etc/passwd".into()],
                    ..Default::default()
                },
                &cfg
            )
            .is_err()
        );
        let many = (0..6).map(|i| format!("https://a{i}.com")).collect();
        assert!(
            normalize_fetch(
                FetchArgs {
                    urls: many,
                    ..Default::default()
                },
                &cfg
            )
            .is_err()
        );
    }
}
