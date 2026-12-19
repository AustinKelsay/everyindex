//! Text-only reranking over a local model server.
use super::{InterpreterError, RERANK_REQUEST_TIMEOUT, RerankInterpreter};
use crate::interpreter::local_http::{Endpoint, PROBE_TIMEOUT, RequestError, ordered};
use serde::Deserialize;
use serde_json::json;
use std::time::Duration;

#[derive(Deserialize)]
#[serde(untagged)]
enum Response {
    Ranked { results: Vec<Row> },
    Array(Vec<Row>),
}

#[derive(Deserialize)]
struct Row {
    index: usize,
    #[serde(default)]
    score: Option<f64>,
    #[serde(default)]
    relevance_score: Option<f64>,
}

impl Row {
    fn resolved_score(&self) -> Result<f64, RequestError> {
        match (self.relevance_score, self.score) {
            (Some(a), Some(b)) if a.is_finite() && b.is_finite() && (a - b).abs() <= 1e-9 => Ok(a),
            (Some(_), Some(_)) => Err(RequestError::Invalid),
            (Some(v), None) | (None, Some(v)) if v.is_finite() => Ok(v),
            _ => Err(RequestError::Invalid),
        }
    }
}

/// Local text Reranker. A root URL selects `/v1/rerank`. The exact `/rerank` route
/// selects TEI's `texts` field, all other routes use `documents`.
pub struct HttpRerankInterpreter {
    endpoint: Endpoint,
    model: Option<String>,
}

impl HttpRerankInterpreter {
    pub fn new(url: &str, model: Option<&str>) -> Result<Self, InterpreterError> {
        let endpoint =
            Endpoint::new(url, "/v1/rerank").map_err(|message| InterpreterError::Rerank {
                message: format!("--rerank-url: {message}"),
            })?;
        Ok(Self {
            endpoint,
            model: model
                .map(str::trim)
                .filter(|m| !m.is_empty())
                .map(str::to_owned),
        })
    }

    /// A bounded readiness check that only sends synthetic text.
    pub fn probe(url: &str, model: Option<&str>) -> Result<(), InterpreterError> {
        Self::new(url, model)?
            .score("everyindex", &["everyindex".into()], PROBE_TIMEOUT)
            .map(|_| ())
            .map_err(rerank_error)
    }

    fn score(
        &self,
        query: &str,
        documents: &[String],
        timeout: Duration,
    ) -> Result<Vec<f64>, RequestError> {
        let field = if matches!(self.endpoint.url.path(), "/rerank" | "/rerank/") {
            "texts"
        } else {
            "documents"
        };
        let mut body = json!({"query":query, (field):documents});
        if let Some(model) = &self.model {
            body["model"] = json!(model);
        }
        let rows = match self.endpoint.post(body, 1024 * 1024, timeout)? {
            Response::Ranked { results } | Response::Array(results) => results,
        };
        let rows = ordered(rows, documents.len(), |row| row.index)?;
        let scores: Vec<f64> = rows
            .into_iter()
            .map(|row| row.resolved_score())
            .collect::<Result<_, _>>()?;
        // Fusion uses probabilities. Transform the entire batch together to preserve ordering.
        let logits = scores.iter().any(|score| !(0.0..=1.0).contains(score));
        Ok(scores
            .into_iter()
            .map(|score| {
                if logits {
                    1.0 / (1.0 + (-score).exp())
                } else {
                    score
                }
            })
            .collect())
    }
}

fn rerank_error(err: RequestError) -> InterpreterError {
    InterpreterError::Rerank {
        message: err.to_string(),
    }
}

impl RerankInterpreter for HttpRerankInterpreter {
    fn rerank(&self, query: &str, documents: &[String]) -> Result<Vec<f64>, InterpreterError> {
        if documents.is_empty() {
            return Ok(Vec::new());
        }
        self.score(query, documents, RERANK_REQUEST_TIMEOUT)
            .map_err(|err| {
                eprintln!("note: HTTP reranking skipped: {err}");
                rerank_error(err)
            })
    }
}
