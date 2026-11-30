//! NCBI PMC ID Converter: PMCID / PMID -> DOI.

use crate::http::{Http, Service};
use crate::text::non_empty;
use crate::{Result, normalize_doi};
use serde_json::Value;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct IdRecord {
    pub doi: Option<String>,
    pub pmcid: Option<String>,
    pub pmid: Option<String>,
}

/// `id` is a PMCID (`PMC123`) or a bare PMID.
pub async fn fetch(http: &Http, id: &str) -> Result<Option<IdRecord>> {
    let url = format!(
        "{}?ids={}&format=json",
        http.config().endpoints.idconv,
        id.trim()
    );
    match http.get(Service::Idconv, &url).await? {
        Some(body) => parse(&body),
        None => Ok(None),
    }
}

pub fn parse(body: &str) -> Result<Option<IdRecord>> {
    let root: Value = serde_json::from_str(body)?;
    let Some(rec) = root["records"].as_array().and_then(|r| r.first()) else {
        return Ok(None);
    };
    if rec["status"].as_str() == Some("error") {
        return Ok(None);
    }
    let text = |k: &str| match &rec[k] {
        Value::String(s) => non_empty(s.as_str()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    };
    Ok(Some(IdRecord {
        doi: text("doi").map(|d| normalize_doi(&d)),
        pmcid: text("pmcid"),
        pmid: text("pmid"),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_pmc_fixture() {
        let r = parse(include_str!("../tests/fixtures/idconv_pmc.json"))
            .unwrap()
            .unwrap();
        assert_eq!(r.doi.as_deref(), Some("10.1093/nar/gks1195"));
        assert_eq!(r.pmcid.as_deref(), Some("PMC3531190"));
        assert_eq!(r.pmid.as_deref(), Some("23193287"));
    }

    #[test]
    fn error_record_is_none() {
        let b =
            r#"{"status":"ok","records":[{"pmcid":"PMC1","status":"error","errmsg":"invalid"}]}"#;
        assert!(parse(b).unwrap().is_none());
    }
}
