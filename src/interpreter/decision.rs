//! Typed non-generative Decision model interpreter contract (ADR 0003).
//!
//! Matches Cloudflare Clef / Jev System One (`/v1/systemone`) semantics:
//! - `Noul` (yes/no calibrated probability)
//! - `Choice` (mutually exclusive declared options with calibrated probabilities)
//! - `Score` (bounded numeric scale with calibrated confidence)

use crate::interpreter::local_http::{Endpoint, PROBE_TIMEOUT};
use crate::interpreter::{InterpreterError, encode_base64};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, HashSet};
use std::fmt;
use std::fs::OpenOptions;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Duration;

pub const DEFAULT_OLLAMA_URL: &str = "http://127.0.0.1:11434";
pub const DEFAULT_CLEF_MODEL: &str = "clef-flash";
pub const DEFAULT_DECISION_SCHEMA_VERSION: &str = "2";
/// Maximum image bytes accepted per Decision image in local HTTP triage (4 MiB).
pub const MAX_DECISION_IMAGE_BYTES: usize = 4 * 1024 * 1024;
/// Maximum number of images attached to one local HTTP triage request.
pub const MAX_DECISION_IMAGES: usize = 8;
/// Maximum combined raw image bytes across all images in one local HTTP triage request (16 MiB).
pub const MAX_DECISION_TOTAL_IMAGE_BYTES: usize = 16 * 1024 * 1024;
const HTTP_DECISION_RESPONSE_LIMIT: u64 = 2 * 1024 * 1024;

fn canonical_f64(v: f64) -> f64 {
    if v == 0.0 { 0.0 } else { v }
}

/// Rejects control characters in `--triage-model` / `EIDX_TRIAGE_MODEL`.
pub fn validate_triage_model(model: &str) -> Result<(), &'static str> {
    if model.chars().any(char::is_control) {
        return Err("model name must not contain control characters");
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum DecisionQuestionKind {
    Noul,
    Choice { options: Vec<String> },
    Score { min: f64, max: f64 },
}

impl DecisionQuestionKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            DecisionQuestionKind::Noul => "noul",
            DecisionQuestionKind::Choice { .. } => "choice",
            DecisionQuestionKind::Score { .. } => "score",
        }
    }
}

impl fmt::Display for DecisionQuestionKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DecisionQuestion {
    pub key: String,
    pub schema_version: String,
    pub instructions: String,
    pub kind: DecisionQuestionKind,
}

impl DecisionQuestion {
    pub fn noul(key: impl Into<String>, instructions: impl Into<String>) -> Self {
        Self {
            key: key.into(),
            schema_version: DEFAULT_DECISION_SCHEMA_VERSION.to_string(),
            instructions: instructions.into(),
            kind: DecisionQuestionKind::Noul,
        }
    }

    pub fn choice(
        key: impl Into<String>,
        instructions: impl Into<String>,
        options: Vec<String>,
    ) -> Self {
        Self {
            key: key.into(),
            schema_version: DEFAULT_DECISION_SCHEMA_VERSION.to_string(),
            instructions: instructions.into(),
            kind: DecisionQuestionKind::Choice { options },
        }
    }

    pub fn score(
        key: impl Into<String>,
        instructions: impl Into<String>,
        min: f64,
        max: f64,
    ) -> Self {
        Self {
            key: key.into(),
            schema_version: DEFAULT_DECISION_SCHEMA_VERSION.to_string(),
            instructions: instructions.into(),
            kind: DecisionQuestionKind::Score { min, max },
        }
    }

    pub fn with_schema_version(mut self, schema_version: impl Into<String>) -> Self {
        self.schema_version = schema_version.into();
        self
    }

    pub fn validate(&self) -> Result<(), InterpreterError> {
        if self.key.trim().is_empty() {
            return Err(InterpreterError::DecisionValidation {
                question_key: self.key.clone(),
                message: "question key must not be empty".to_string(),
            });
        }
        if self.schema_version.trim().is_empty() {
            return Err(InterpreterError::DecisionValidation {
                question_key: self.key.clone(),
                message: "schema_version must not be empty".to_string(),
            });
        }
        if self.instructions.trim().is_empty() {
            return Err(InterpreterError::DecisionValidation {
                question_key: self.key.clone(),
                message: "instructions must not be empty".to_string(),
            });
        }

        match &self.kind {
            DecisionQuestionKind::Noul => Ok(()),
            DecisionQuestionKind::Choice { options } => {
                if options.len() < 2 {
                    return Err(InterpreterError::DecisionValidation {
                        question_key: self.key.clone(),
                        message: "choice question requires at least 2 options".to_string(),
                    });
                }
                let mut seen = HashSet::with_capacity(options.len());
                for opt in options {
                    if opt.trim().is_empty() {
                        return Err(InterpreterError::DecisionValidation {
                            question_key: self.key.clone(),
                            message: "choice options must not be empty".to_string(),
                        });
                    }
                    if !seen.insert(opt.as_str()) {
                        return Err(InterpreterError::DecisionValidation {
                            question_key: self.key.clone(),
                            message: format!("duplicate choice option '{opt}'"),
                        });
                    }
                }
                Ok(())
            }
            DecisionQuestionKind::Score { min, max } => {
                if !min.is_finite() || !max.is_finite() || max <= min {
                    return Err(InterpreterError::DecisionValidation {
                        question_key: self.key.clone(),
                        message: format!(
                            "score question requires finite bounds with max > min (got {min}..={max})"
                        ),
                    });
                }
                Ok(())
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DecisionImage {
    Path(PathBuf),
    Bytes { bytes: Vec<u8>, mime_type: String },
}

impl DecisionImage {
    pub fn from_path(path: impl Into<PathBuf>) -> Self {
        Self::Path(path.into())
    }

    pub fn from_bytes(bytes: Vec<u8>, mime_type: impl Into<String>) -> Self {
        Self::Bytes {
            bytes,
            mime_type: mime_type.into(),
        }
    }

    pub fn read_bytes(&self) -> Result<Vec<u8>, InterpreterError> {
        match self {
            DecisionImage::Path(path) => Ok(std::fs::read(path)?),
            DecisionImage::Bytes { bytes, .. } => Ok(bytes.clone()),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DecisionInput {
    pub text: Option<String>,
    pub images: Vec<DecisionImage>,
}

impl DecisionInput {
    pub fn from_text(text: impl Into<String>) -> Self {
        Self {
            text: Some(text.into()),
            images: Vec::new(),
        }
    }

    pub fn from_image(image: DecisionImage) -> Self {
        Self {
            text: None,
            images: vec![image],
        }
    }

    pub fn from_image_path(path: impl Into<PathBuf>) -> Self {
        Self::from_image(DecisionImage::from_path(path))
    }

    pub fn from_image_bytes(bytes: Vec<u8>, mime_type: impl Into<String>) -> Self {
        Self::from_image(DecisionImage::from_bytes(bytes, mime_type))
    }

    pub fn with_text(mut self, text: impl Into<String>) -> Self {
        self.text = Some(text.into());
        self
    }

    pub fn with_image(mut self, image: DecisionImage) -> Self {
        self.images.push(image);
        self
    }

    pub fn is_empty(&self) -> bool {
        let has_text = self.text.as_deref().is_some_and(|t| !t.trim().is_empty());
        !has_text && self.images.is_empty()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DecisionResult {
    pub question_key: String,
    pub schema_version: String,
    pub model_id: String,
    pub decision_type: String,
    pub outcome: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub score: Option<f64>,
    pub confidence: f64,
    pub probabilities: BTreeMap<String, f64>,
}

impl DecisionResult {
    pub fn noul(
        question_key: impl Into<String>,
        schema_version: impl Into<String>,
        model_id: impl Into<String>,
        yes_probability: f64,
    ) -> Result<Self, InterpreterError> {
        let question_key = question_key.into();
        if !yes_probability.is_finite() || !(0.0..=1.0).contains(&yes_probability) {
            return Err(InterpreterError::DecisionValidation {
                question_key,
                message: format!(
                    "noul probability must be finite in 0.0..=1.0, got {yes_probability}"
                ),
            });
        }
        let no_probability = (1.0 - yes_probability).clamp(0.0, 1.0);
        let (outcome, confidence) = if yes_probability >= 0.5 {
            ("yes".to_string(), yes_probability)
        } else {
            ("no".to_string(), no_probability)
        };
        let mut probabilities = BTreeMap::new();
        probabilities.insert("no".to_string(), no_probability);
        probabilities.insert("yes".to_string(), yes_probability);
        Ok(Self {
            question_key,
            schema_version: schema_version.into(),
            model_id: model_id.into(),
            decision_type: "noul".to_string(),
            outcome,
            score: None,
            confidence,
            probabilities,
        })
    }

    pub fn choice(
        question_key: impl Into<String>,
        schema_version: impl Into<String>,
        model_id: impl Into<String>,
        outcome: impl Into<String>,
        confidence: f64,
        probabilities: BTreeMap<String, f64>,
    ) -> Self {
        Self {
            question_key: question_key.into(),
            schema_version: schema_version.into(),
            model_id: model_id.into(),
            decision_type: "choice".to_string(),
            outcome: outcome.into(),
            score: None,
            confidence,
            probabilities,
        }
    }

    pub fn score(
        question_key: impl Into<String>,
        schema_version: impl Into<String>,
        model_id: impl Into<String>,
        value: f64,
        confidence: f64,
        probabilities: BTreeMap<String, f64>,
    ) -> Self {
        Self {
            question_key: question_key.into(),
            schema_version: schema_version.into(),
            model_id: model_id.into(),
            decision_type: "score".to_string(),
            outcome: format_score_outcome(value),
            score: Some(value),
            confidence,
            probabilities,
        }
    }

    pub fn validate_against(&self, question: &DecisionQuestion) -> Result<(), InterpreterError> {
        question.validate()?;

        if self.question_key != question.key {
            return Err(InterpreterError::DecisionValidation {
                question_key: question.key.clone(),
                message: format!(
                    "result question_key '{}' does not match expected '{}'",
                    self.question_key, question.key
                ),
            });
        }
        if self.schema_version != question.schema_version {
            return Err(InterpreterError::DecisionValidation {
                question_key: question.key.clone(),
                message: format!(
                    "result schema_version '{}' does not match expected '{}'",
                    self.schema_version, question.schema_version
                ),
            });
        }
        if self.model_id.trim().is_empty() {
            return Err(InterpreterError::DecisionValidation {
                question_key: question.key.clone(),
                message: "model_id must not be empty".to_string(),
            });
        }
        if self.decision_type != question.kind.as_str() {
            return Err(InterpreterError::DecisionValidation {
                question_key: question.key.clone(),
                message: format!(
                    "result decision_type '{}' does not match expected '{}'",
                    self.decision_type,
                    question.kind.as_str()
                ),
            });
        }
        if !self.confidence.is_finite() || !(0.0..=1.0).contains(&self.confidence) {
            return Err(InterpreterError::DecisionValidation {
                question_key: question.key.clone(),
                message: format!(
                    "confidence must be finite in 0.0..=1.0, got {}",
                    self.confidence
                ),
            });
        }
        for (label, prob) in &self.probabilities {
            if !prob.is_finite() || !(0.0..=1.0).contains(prob) {
                return Err(InterpreterError::DecisionValidation {
                    question_key: question.key.clone(),
                    message: format!(
                        "probability for '{label}' must be finite in 0.0..=1.0, got {prob}"
                    ),
                });
            }
        }

        match &question.kind {
            DecisionQuestionKind::Noul => {
                if self.outcome != "yes" && self.outcome != "no" {
                    return Err(InterpreterError::DecisionValidation {
                        question_key: question.key.clone(),
                        message: format!(
                            "noul outcome must be 'yes' or 'no' without prose, got '{}'",
                            self.outcome
                        ),
                    });
                }
                if self.score.is_some() {
                    return Err(InterpreterError::DecisionValidation {
                        question_key: question.key.clone(),
                        message: "noul decision must not set a numeric score".to_string(),
                    });
                }
                for key in self.probabilities.keys() {
                    if key != "yes" && key != "no" {
                        return Err(InterpreterError::DecisionValidation {
                            question_key: question.key.clone(),
                            message: format!(
                                "noul probabilities may only contain 'yes'/'no', got '{key}'"
                            ),
                        });
                    }
                }
                if !self.probabilities.contains_key("yes") || !self.probabilities.contains_key("no")
                {
                    return Err(InterpreterError::DecisionValidation {
                        question_key: question.key.clone(),
                        message: "noul probabilities must contain both 'yes' and 'no'".to_string(),
                    });
                }
                Ok(())
            }
            DecisionQuestionKind::Choice { options } => {
                if !options.iter().any(|opt| opt == &self.outcome) {
                    return Err(InterpreterError::DecisionValidation {
                        question_key: question.key.clone(),
                        message: format!(
                            "choice outcome '{}' is not one of the declared options {:?}",
                            self.outcome, options
                        ),
                    });
                }
                if self.score.is_some() {
                    return Err(InterpreterError::DecisionValidation {
                        question_key: question.key.clone(),
                        message: "choice decision must not set a numeric score".to_string(),
                    });
                }
                for key in self.probabilities.keys() {
                    if !options.iter().any(|opt| opt == key) {
                        return Err(InterpreterError::DecisionValidation {
                            question_key: question.key.clone(),
                            message: format!(
                                "choice probability key '{key}' is not one of the declared options {:?}",
                                options
                            ),
                        });
                    }
                }
                Ok(())
            }
            DecisionQuestionKind::Score { min, max } => {
                let Some(val) = self.score else {
                    return Err(InterpreterError::DecisionValidation {
                        question_key: question.key.clone(),
                        message: "score decision must include a numeric score value".to_string(),
                    });
                };
                if !val.is_finite() || val < *min || val > *max {
                    return Err(InterpreterError::DecisionValidation {
                        question_key: question.key.clone(),
                        message: format!("score {val} is outside declared range {min}..={max}"),
                    });
                }
                let parsed: f64 =
                    self.outcome
                        .parse()
                        .map_err(|_| InterpreterError::DecisionValidation {
                            question_key: question.key.clone(),
                            message: format!(
                                "score outcome must be a formatted number without prose, got '{}'",
                                self.outcome
                            ),
                        })?;
                if !parsed.is_finite() || (parsed - val).abs() > 1e-3 {
                    return Err(InterpreterError::DecisionValidation {
                        question_key: question.key.clone(),
                        message: format!(
                            "score outcome '{}' does not match numeric score {val}",
                            self.outcome
                        ),
                    });
                }
                Ok(())
            }
        }
    }
}

pub fn validate_decision_results(
    questions: &[DecisionQuestion],
    results: &[DecisionResult],
) -> Result<(), InterpreterError> {
    if questions.is_empty() {
        return Err(InterpreterError::DecisionValidation {
            question_key: String::new(),
            message: "at least one DecisionQuestion is required".to_string(),
        });
    }
    if results.len() != questions.len() {
        return Err(InterpreterError::DecisionValidation {
            question_key: questions[0].key.clone(),
            message: format!(
                "expected {} decision results, got {}",
                questions.len(),
                results.len()
            ),
        });
    }
    let mut seen_keys = HashSet::with_capacity(questions.len());
    for (question, result) in questions.iter().zip(results.iter()) {
        if !seen_keys.insert(question.key.as_str()) {
            return Err(InterpreterError::DecisionValidation {
                question_key: question.key.clone(),
                message: format!("duplicate question key '{}'", question.key),
            });
        }
        result.validate_against(question)?;
    }
    Ok(())
}

pub(crate) fn format_score_outcome(value: f64) -> String {
    if !value.is_finite() {
        return value.to_string();
    }
    let formatted = format!("{value:.4}");
    let trimmed = formatted.trim_end_matches('0').trim_end_matches('.');
    if trimmed.is_empty() || trimmed == "-0" {
        "0".to_string()
    } else {
        trimmed.to_string()
    }
}

pub trait DecisionInterpreter: Send + Sync {
    fn model_id(&self) -> &str;
    fn evaluate(
        &self,
        input: &DecisionInput,
        questions: &[DecisionQuestion],
    ) -> Result<Vec<DecisionResult>, InterpreterError>;
}

const DEFAULT_OLLAMA_TIMEOUT_SECS: u64 = 120;

/// Local Ollama `/v1/systemone` client for Cloudflare Clef (`clef-flash` 9B default,
/// configurable to `clef` 27B) and compatible Jev/System One decision models.
pub struct OllamaClefInterpreter {
    base_url: String,
    model_id: String,
    agent: ureq::Agent,
}

impl OllamaClefInterpreter {
    pub fn new(base_url: impl Into<String>, model_id: impl Into<String>) -> Self {
        let base_url = base_url.into().trim_end_matches('/').to_string();
        let config = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(DEFAULT_OLLAMA_TIMEOUT_SECS)))
            .http_status_as_error(false)
            .build();
        Self {
            base_url,
            model_id: model_id.into(),
            agent: ureq::Agent::new_with_config(config),
        }
    }

    pub fn default_local() -> Self {
        Self::new(DEFAULT_OLLAMA_URL, DEFAULT_CLEF_MODEL)
    }

    pub fn from_env() -> Self {
        let base_url = std::env::var("EIDX_OLLAMA_URL")
            .ok()
            .filter(|v| !v.trim().is_empty())
            .unwrap_or_else(|| DEFAULT_OLLAMA_URL.to_string());
        let model_id = std::env::var("EIDX_CLEF_MODEL")
            .ok()
            .filter(|v| !v.trim().is_empty())
            .unwrap_or_else(|| DEFAULT_CLEF_MODEL.to_string());
        Self::new(base_url, model_id)
    }

    pub fn base_url(&self) -> &str {
        &self.base_url
    }
}

impl DecisionInterpreter for OllamaClefInterpreter {
    fn model_id(&self) -> &str {
        &self.model_id
    }

    fn evaluate(
        &self,
        input: &DecisionInput,
        questions: &[DecisionQuestion],
    ) -> Result<Vec<DecisionResult>, InterpreterError> {
        if questions.is_empty() {
            return Err(InterpreterError::DecisionValidation {
                question_key: String::new(),
                message: "at least one DecisionQuestion is required".to_string(),
            });
        }
        if input.is_empty() {
            return Err(InterpreterError::DecisionValidation {
                question_key: questions[0].key.clone(),
                message: "DecisionInput must provide text and/or at least one image".to_string(),
            });
        }

        let mut seen_keys = HashSet::with_capacity(questions.len());
        let mut questions_obj = Map::new();
        for q in questions {
            q.validate()?;
            if !seen_keys.insert(q.key.as_str()) {
                return Err(InterpreterError::DecisionValidation {
                    question_key: q.key.clone(),
                    message: format!("duplicate question key '{}'", q.key),
                });
            }
            questions_obj.insert(q.key.clone(), build_systemone_question_payload(q));
        }

        let state = input
            .text
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("Evaluate the attached image(s).")
            .to_string();

        let mut payload = Map::new();
        payload.insert("model".to_string(), Value::String(self.model_id.clone()));
        payload.insert("state".to_string(), Value::String(state));
        if !input.images.is_empty() {
            let mut encoded_images = Vec::with_capacity(input.images.len());
            for img in &input.images {
                let bytes = img.read_bytes()?;
                encoded_images.push(Value::String(encode_base64(&bytes)));
            }
            payload.insert("images".to_string(), Value::Array(encoded_images));
        }
        payload.insert("questions".to_string(), Value::Object(questions_obj));

        let url = format!("{}/v1/systemone", self.base_url);
        let mut response = self
            .agent
            .post(&url)
            .send_json(Value::Object(payload))
            .map_err(|err| InterpreterError::DecisionEvaluation {
                message: format!("POST {url} failed: {err}"),
            })?;

        let status = response.status().as_u16();
        let body_text = response.body_mut().read_to_string().map_err(|err| {
            InterpreterError::DecisionEvaluation {
                message: format!("failed reading response body from {url}: {err}"),
            }
        })?;

        if !(200..300).contains(&status) {
            return Err(InterpreterError::DecisionEvaluation {
                message: format!(
                    "Ollama /v1/systemone returned HTTP {status}: {}",
                    body_text.trim()
                ),
            });
        }

        let response_json: Value = serde_json::from_str(&body_text).map_err(|err| {
            InterpreterError::DecisionEvaluation {
                message: format!("invalid JSON from Ollama /v1/systemone: {err}"),
            }
        })?;

        let answers = response_json
            .get("answers")
            .and_then(Value::as_object)
            .ok_or_else(|| InterpreterError::DecisionEvaluation {
                message: "Ollama /v1/systemone response missing 'answers' object".to_string(),
            })?;

        let mut results = Vec::with_capacity(questions.len());
        for q in questions {
            let raw_answer =
                answers
                    .get(&q.key)
                    .ok_or_else(|| InterpreterError::DecisionValidation {
                        question_key: q.key.clone(),
                        message: "local HTTP triage response missing answer for question"
                            .to_string(),
                    })?;
            let result = parse_systemone_answer(q, &self.model_id, raw_answer)
                .and_then(|res| {
                    res.validate_against(q)?;
                    Ok(res)
                })
                .map_err(|_| InterpreterError::DecisionValidation {
                    question_key: q.key.clone(),
                    message: "local HTTP triage server returned invalid decision answer"
                        .to_string(),
                })?;
            results.push(result);
        }

        validate_decision_results(questions, &results).map_err(|_| {
            InterpreterError::DecisionEvaluation {
                message: "local HTTP triage server returned invalid decision results".to_string(),
            }
        })?;
        Ok(results)
    }
}

fn build_systemone_question_payload(question: &DecisionQuestion) -> Value {
    match &question.kind {
        DecisionQuestionKind::Noul => serde_json::json!({
            "type": "noul",
            "instructions": question.instructions,
        }),
        DecisionQuestionKind::Choice { options } => {
            let mut criteria = Map::new();
            for opt in options {
                criteria.insert(opt.clone(), Value::String(opt.clone()));
            }
            serde_json::json!({
                "type": "choice",
                "instructions": question.instructions,
                "criteria": criteria,
            })
        }
        DecisionQuestionKind::Score { min, max } => {
            let levels = build_score_rubric_levels(*min, *max);
            serde_json::json!({
                "type": "score",
                "instructions": question.instructions,
                "criteria": levels,
            })
        }
    }
}

fn build_score_rubric_levels(min: f64, max: f64) -> Vec<String> {
    let span = max - min;
    let rounded_span = span.round();
    let is_small_int_range =
        min.fract().abs() < 1e-9 && max.fract().abs() < 1e-9 && (1.0..=9.0).contains(&rounded_span);

    let steps = if is_small_int_range {
        (rounded_span as usize) + 1
    } else {
        5
    };

    (0..steps)
        .map(|i| {
            let val = min + (i as f64 / (steps - 1) as f64) * span;
            format_score_outcome(val)
        })
        .collect()
}

fn parse_systemone_answer(
    question: &DecisionQuestion,
    model_id: &str,
    raw: &Value,
) -> Result<DecisionResult, InterpreterError> {
    match &question.kind {
        DecisionQuestionKind::Noul => {
            let yes_prob = if let Some(p) = raw.as_f64() {
                p
            } else if let Some(obj) = raw.as_object() {
                obj.get("noul")
                    .or_else(|| obj.get("probability"))
                    .and_then(Value::as_f64)
                    .ok_or_else(|| InterpreterError::DecisionValidation {
                        question_key: question.key.clone(),
                        message: "noul answer missing numeric 'noul' or 'probability' field"
                            .to_string(),
                    })?
            } else {
                return Err(InterpreterError::DecisionValidation {
                    question_key: question.key.clone(),
                    message: "noul answer must be a number or object".to_string(),
                });
            };
            DecisionResult::noul(&question.key, &question.schema_version, model_id, yes_prob)
        }
        DecisionQuestionKind::Choice { .. } => {
            let obj = raw
                .as_object()
                .ok_or_else(|| InterpreterError::DecisionValidation {
                    question_key: question.key.clone(),
                    message: "choice answer must be a JSON object".to_string(),
                })?;
            let choice = obj
                .get("choice")
                .and_then(Value::as_str)
                .ok_or_else(|| InterpreterError::DecisionValidation {
                    question_key: question.key.clone(),
                    message: "choice answer missing string 'choice' field".to_string(),
                })?
                .to_string();
            let probabilities = parse_probabilities_map(&question.key, obj.get("probabilities"))?;
            let confidence = match obj.get("confidence") {
                Some(val) => val
                    .as_f64()
                    .ok_or_else(|| InterpreterError::DecisionValidation {
                        question_key: question.key.clone(),
                        message: "choice 'confidence' must be a number".to_string(),
                    })?,
                None => *probabilities.get(&choice).ok_or_else(|| {
                    InterpreterError::DecisionValidation {
                        question_key: question.key.clone(),
                        message: format!(
                            "choice answer missing 'confidence' and probability for '{choice}'"
                        ),
                    }
                })?,
            };
            Ok(DecisionResult::choice(
                &question.key,
                &question.schema_version,
                model_id,
                choice,
                confidence,
                probabilities,
            ))
        }
        DecisionQuestionKind::Score { min, max } => {
            let obj = raw
                .as_object()
                .ok_or_else(|| InterpreterError::DecisionValidation {
                    question_key: question.key.clone(),
                    message: "score answer must be a JSON object".to_string(),
                })?;
            let raw_score = obj.get("score").and_then(Value::as_f64).ok_or_else(|| {
                InterpreterError::DecisionValidation {
                    question_key: question.key.clone(),
                    message: "score answer missing numeric 'score' field".to_string(),
                }
            })?;
            if !raw_score.is_finite() {
                return Err(InterpreterError::DecisionValidation {
                    question_key: question.key.clone(),
                    message: "score must be finite".to_string(),
                });
            }

            let probabilities = parse_probabilities_map(&question.key, obj.get("probabilities"))?;
            let mapped_score = if let Some(legend) = obj.get("legend").and_then(Value::as_object)
                && legend.len() >= 2
            {
                let max_idx = (legend.len() - 1) as f64;
                if raw_score < 0.0 || raw_score > max_idx {
                    return Err(InterpreterError::DecisionValidation {
                        question_key: question.key.clone(),
                        message: format!(
                            "rubric score {raw_score} outside legend range 0..={max_idx}"
                        ),
                    });
                }
                let scaled = min + (raw_score / max_idx) * (max - min);
                scaled.clamp(*min, *max)
            } else {
                raw_score
            };

            let confidence = match obj.get("confidence") {
                Some(val) => val
                    .as_f64()
                    .ok_or_else(|| InterpreterError::DecisionValidation {
                        question_key: question.key.clone(),
                        message: "score 'confidence' must be a number".to_string(),
                    })?,
                None => probabilities
                    .values()
                    .copied()
                    .fold(f64::NEG_INFINITY, f64::max),
            };
            if !confidence.is_finite() {
                return Err(InterpreterError::DecisionValidation {
                    question_key: question.key.clone(),
                    message: "score answer missing finite 'confidence'".to_string(),
                });
            }

            Ok(DecisionResult::score(
                &question.key,
                &question.schema_version,
                model_id,
                mapped_score,
                confidence,
                probabilities,
            ))
        }
    }
}

fn parse_probabilities_map(
    question_key: &str,
    raw: Option<&Value>,
) -> Result<BTreeMap<String, f64>, InterpreterError> {
    let Some(val) = raw else {
        return Ok(BTreeMap::new());
    };
    if val.is_null() {
        return Ok(BTreeMap::new());
    }
    let obj = val
        .as_object()
        .ok_or_else(|| InterpreterError::DecisionValidation {
            question_key: question_key.to_string(),
            message: "'probabilities' must be a JSON object".to_string(),
        })?;
    let mut map = BTreeMap::new();
    for (k, v) in obj {
        let p = v
            .as_f64()
            .ok_or_else(|| InterpreterError::DecisionValidation {
                question_key: question_key.to_string(),
                message: format!("probability for '{k}' must be a number"),
            })?;
        map.insert(k.clone(), canonical_f64(p));
    }
    Ok(map)
}

/// Cross-platform local loopback HTTP Decision / Triage Interpreter (ADR 0033).
///
/// Bare origins default to `/v1/chat/completions` (OpenAI-compatible JSON mode); paths ending in
/// `/systemone` or `/v1/systemone` speak the System One JSON protocol over the same loopback-pinned,
/// proxy-free, redirect-free transport.
pub struct HttpDecisionInterpreter {
    endpoint: Endpoint,
    model: Option<String>,
    model_id: String,
    use_systemone: bool,
}

impl HttpDecisionInterpreter {
    pub fn new(url: &str, model: Option<&str>) -> Result<Self, InterpreterError> {
        let endpoint = Endpoint::new(url, "/v1/chat/completions").map_err(|message| {
            InterpreterError::DecisionEvaluation {
                message: format!("--triage-url: {message}"),
            }
        })?;
        let model = match model {
            Some(raw) => {
                validate_triage_model(raw).map_err(|message| {
                    InterpreterError::DecisionEvaluation {
                        message: format!("--triage-model: {message}"),
                    }
                })?;
                let trimmed = raw.trim();
                (!trimmed.is_empty()).then(|| trimmed.to_owned())
            }
            None => None,
        };
        let model_id = match model.as_deref() {
            Some(m) => format!("http_triage:{m}"),
            None => "http_triage:default".to_string(),
        };
        let path = endpoint.url.path().trim_end_matches('/');
        let use_systemone = path.ends_with("/v1/systemone") || path.ends_with("/systemone");
        Ok(Self {
            endpoint,
            model,
            model_id,
            use_systemone,
        })
    }

    /// Probes the configured local HTTP triage endpoint using a tiny synthetic text-only `Noul`
    /// question under `PROBE_TIMEOUT` (2 s). Used by `eidx doctor` without opening any Catalog.
    pub fn probe(url: &str, model: Option<&str>) -> Result<(), InterpreterError> {
        let client = Self::new(url, model)?;
        let q = DecisionQuestion::noul(
            "probe",
            "Return valid JSON for this synthetic readiness probe.",
        );
        let input = DecisionInput::from_text("Everyindex local triage readiness check.");
        let results = client.evaluate_with_timeout(&input, &[q], PROBE_TIMEOUT)?;
        if results.len() != 1 {
            return Err(InterpreterError::DecisionEvaluation {
                message: "local HTTP triage probe returned unexpected result count".to_string(),
            });
        }
        Ok(())
    }

    fn evaluate_with_timeout(
        &self,
        input: &DecisionInput,
        questions: &[DecisionQuestion],
        timeout: Duration,
    ) -> Result<Vec<DecisionResult>, InterpreterError> {
        if questions.is_empty() {
            return Err(InterpreterError::DecisionValidation {
                question_key: String::new(),
                message: "at least one DecisionQuestion is required".to_string(),
            });
        }
        if input.is_empty() {
            return Err(InterpreterError::DecisionValidation {
                question_key: questions[0].key.clone(),
                message: "DecisionInput must provide text and/or at least one image".to_string(),
            });
        }

        let mut seen_keys = HashSet::with_capacity(questions.len());
        for q in questions {
            q.validate()?;
            if !seen_keys.insert(q.key.as_str()) {
                return Err(InterpreterError::DecisionValidation {
                    question_key: q.key.clone(),
                    message: format!("duplicate question key '{}'", q.key),
                });
            }
        }

        let encoded_images = read_all_bounded_decision_images(&input.images)?;

        if self.use_systemone {
            return self.evaluate_systemone(input, questions, &encoded_images, timeout);
        }
        self.evaluate_openai_chat(input, questions, &encoded_images, timeout)
    }

    fn evaluate_systemone(
        &self,
        input: &DecisionInput,
        questions: &[DecisionQuestion],
        encoded_images: &[(String, String)],
        timeout: Duration,
    ) -> Result<Vec<DecisionResult>, InterpreterError> {
        let mut questions_obj = Map::new();
        for q in questions {
            questions_obj.insert(q.key.clone(), build_systemone_question_payload(q));
        }
        let state = input
            .text
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("Evaluate the attached image(s).")
            .to_string();

        let mut payload = Map::new();
        if let Some(ref model) = self.model {
            payload.insert("model".to_string(), Value::String(model.clone()));
        }
        payload.insert("state".to_string(), Value::String(state));
        if !encoded_images.is_empty() {
            payload.insert(
                "images".to_string(),
                Value::Array(
                    encoded_images
                        .iter()
                        .map(|(_, b64)| Value::String(b64.clone()))
                        .collect(),
                ),
            );
        }
        payload.insert("questions".to_string(), Value::Object(questions_obj));

        let response_json: Value = self
            .endpoint
            .post(
                Value::Object(payload),
                HTTP_DECISION_RESPONSE_LIMIT,
                timeout,
            )
            .map_err(|err| InterpreterError::DecisionEvaluation {
                message: format!("local HTTP triage request failed: {err}"),
            })?;

        let answers = response_json
            .get("answers")
            .and_then(Value::as_object)
            .ok_or_else(|| InterpreterError::DecisionEvaluation {
                message: "local HTTP triage response missing 'answers' object".to_string(),
            })?;

        let mut results = Vec::with_capacity(questions.len());
        for q in questions {
            let raw_answer =
                answers
                    .get(&q.key)
                    .ok_or_else(|| InterpreterError::DecisionValidation {
                        question_key: q.key.clone(),
                        message: "local HTTP triage response missing answer for question"
                            .to_string(),
                    })?;
            let result = parse_systemone_answer(q, &self.model_id, raw_answer)
                .and_then(|res| {
                    res.validate_against(q)?;
                    Ok(res)
                })
                .map_err(|_| InterpreterError::DecisionValidation {
                    question_key: q.key.clone(),
                    message: "local HTTP triage server returned invalid decision answer"
                        .to_string(),
                })?;
            results.push(result);
        }

        validate_decision_results(questions, &results).map_err(|_| {
            InterpreterError::DecisionEvaluation {
                message: "local HTTP triage server returned invalid decision results".to_string(),
            }
        })?;
        Ok(results)
    }

    fn evaluate_openai_chat(
        &self,
        input: &DecisionInput,
        questions: &[DecisionQuestion],
        encoded_images: &[(String, String)],
        timeout: Duration,
    ) -> Result<Vec<DecisionResult>, InterpreterError> {
        let system_prompt = build_openai_triage_system_prompt(questions);
        let user_text = input
            .text
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("Evaluate the attached image(s).");

        let user_content = if encoded_images.is_empty() {
            Value::String(user_text.to_string())
        } else {
            let mut parts = Vec::with_capacity(1 + encoded_images.len());
            parts.push(serde_json::json!({
                "type": "text",
                "text": user_text,
            }));
            for (mime, b64) in encoded_images {
                parts.push(serde_json::json!({
                    "type": "image_url",
                    "image_url": {
                        "url": format!("data:{mime};base64,{b64}")
                    }
                }));
            }
            Value::Array(parts)
        };

        let mut payload = Map::new();
        if let Some(ref model) = self.model {
            payload.insert("model".to_string(), Value::String(model.clone()));
        }
        payload.insert("temperature".to_string(), serde_json::json!(0.0));
        payload.insert(
            "response_format".to_string(),
            serde_json::json!({ "type": "json_object" }),
        );
        payload.insert(
            "messages".to_string(),
            serde_json::json!([
                { "role": "system", "content": system_prompt },
                { "role": "user", "content": user_content }
            ]),
        );

        let response_json: Value = self
            .endpoint
            .post(
                Value::Object(payload),
                HTTP_DECISION_RESPONSE_LIMIT,
                timeout,
            )
            .map_err(|err| InterpreterError::DecisionEvaluation {
                message: format!("local HTTP triage request failed: {err}"),
            })?;

        let content_str = extract_openai_chat_content(&response_json)?;
        let json_str = strip_outer_json_fence(&content_str);
        let parsed: Value =
            serde_json::from_str(json_str).map_err(|_| InterpreterError::DecisionEvaluation {
                message: "local HTTP triage model returned non-JSON content".to_string(),
            })?;

        let root_obj = parsed
            .as_object()
            .ok_or_else(|| InterpreterError::DecisionEvaluation {
                message: "local HTTP triage JSON content must be an object".to_string(),
            })?;

        let answers = resolve_openai_answers_object(root_obj, questions)?;

        let mut results = Vec::with_capacity(questions.len());
        for q in questions {
            let raw_answer =
                answers
                    .get(&q.key)
                    .ok_or_else(|| InterpreterError::DecisionValidation {
                        question_key: q.key.clone(),
                        message: "local HTTP triage response missing answer for question"
                            .to_string(),
                    })?;
            let result = parse_http_decision_answer(q, &self.model_id, raw_answer)
                .and_then(|res| {
                    res.validate_against(q)?;
                    Ok(res)
                })
                .map_err(|_| InterpreterError::DecisionValidation {
                    question_key: q.key.clone(),
                    message: "local HTTP triage server returned invalid decision answer"
                        .to_string(),
                })?;
            results.push(result);
        }

        validate_decision_results(questions, &results).map_err(|_| {
            InterpreterError::DecisionEvaluation {
                message: "local HTTP triage server returned invalid decision results".to_string(),
            }
        })?;
        Ok(results)
    }
}

impl DecisionInterpreter for HttpDecisionInterpreter {
    fn model_id(&self) -> &str {
        &self.model_id
    }

    fn evaluate(
        &self,
        input: &DecisionInput,
        questions: &[DecisionQuestion],
    ) -> Result<Vec<DecisionResult>, InterpreterError> {
        self.evaluate_with_timeout(
            input,
            questions,
            Duration::from_secs(DEFAULT_OLLAMA_TIMEOUT_SECS),
        )
    }
}

fn build_openai_triage_system_prompt(questions: &[DecisionQuestion]) -> String {
    let mut spec = Map::new();
    for q in questions {
        let entry = match &q.kind {
            DecisionQuestionKind::Noul => serde_json::json!({
                "type": "noul",
                "instructions": q.instructions,
                "output_schema": { "probability": "number in 0.0..=1.0 (probability of yes)" }
            }),
            DecisionQuestionKind::Choice { options } => serde_json::json!({
                "type": "choice",
                "instructions": q.instructions,
                "options": options,
                "output_schema": {
                    "choice": "exact string from options",
                    "confidence": "number in 0.0..=1.0",
                    "probabilities": "optional map of option -> probability in 0.0..=1.0"
                }
            }),
            DecisionQuestionKind::Score { min, max } => serde_json::json!({
                "type": "score",
                "instructions": q.instructions,
                "min": min,
                "max": max,
                "output_schema": {
                    "score": "number in min..=max",
                    "confidence": "number in 0.0..=1.0"
                }
            }),
        };
        spec.insert(q.key.clone(), entry);
    }
    let spec_json = serde_json::to_string(&Value::Object(spec)).unwrap_or_default();
    format!(
        "You are a calibrated, non-generative decision classifier. Evaluate the user input against every question below and return ONLY a single valid JSON object with top-level key \"answers\" mapping each question key to its structured answer. Do not include commentary or markdown prose.\nQuestions: {spec_json}"
    )
}

fn extract_openai_chat_content(response: &Value) -> Result<String, InterpreterError> {
    let message = response
        .get("choices")
        .and_then(Value::as_array)
        .and_then(|arr| arr.first())
        .and_then(|c| c.get("message"))
        .ok_or_else(|| InterpreterError::DecisionEvaluation {
            message: "local HTTP triage response missing choices[0].message".to_string(),
        })?;

    match message.get("content") {
        Some(Value::String(s)) if !s.trim().is_empty() => Ok(s.clone()),
        Some(Value::Array(parts)) => {
            let mut out = String::new();
            for part in parts {
                if part.get("type").and_then(Value::as_str) == Some("text")
                    && let Some(text) = part.get("text").and_then(Value::as_str)
                {
                    out.push_str(text);
                }
            }
            if out.trim().is_empty() {
                Err(InterpreterError::DecisionEvaluation {
                    message: "local HTTP triage response contained empty message content"
                        .to_string(),
                })
            } else {
                Ok(out)
            }
        }
        _ => Err(InterpreterError::DecisionEvaluation {
            message: "local HTTP triage response missing text message content".to_string(),
        }),
    }
}

fn strip_outer_json_fence(raw: &str) -> &str {
    let trimmed = raw.trim();
    if let Some(rest) = trimmed.strip_prefix("```") {
        // Optional language tag on the opening fence line (e.g. ```json or ```JSON)
        if let Some(newline_idx) = rest.find('\n') {
            let lang = rest[..newline_idx].trim();
            if (lang.is_empty() || lang.eq_ignore_ascii_case("json"))
                && let Some(inner) = rest[newline_idx + 1..].strip_suffix("```")
            {
                return inner.trim();
            }
        }
    }
    trimmed
}

fn resolve_openai_answers_object<'a>(
    root_obj: &'a Map<String, Value>,
    questions: &[DecisionQuestion],
) -> Result<&'a Map<String, Value>, InterpreterError> {
    let has_answers_question = questions.iter().any(|q| q.key == "answers");
    if let Some(ans_val) = root_obj.get("answers") {
        if has_answers_question {
            if let Some(obj) = ans_val.as_object()
                && obj.contains_key("answers")
            {
                return Ok(obj);
            }
            return Ok(root_obj);
        }
        return ans_val
            .as_object()
            .ok_or_else(|| InterpreterError::DecisionEvaluation {
                message: "local HTTP triage 'answers' field must be a JSON object".to_string(),
            });
    }
    Ok(root_obj)
}

fn optional_strict_f64(
    question_key: &str,
    obj: &Map<String, Value>,
    field: &str,
) -> Result<Option<f64>, InterpreterError> {
    match obj.get(field) {
        None | Some(Value::Null) => Ok(None),
        Some(val) => {
            let num = val
                .as_f64()
                .ok_or_else(|| InterpreterError::DecisionValidation {
                    question_key: question_key.to_string(),
                    message: format!("'{field}' must be a finite number"),
                })?;
            if !num.is_finite() {
                return Err(InterpreterError::DecisionValidation {
                    question_key: question_key.to_string(),
                    message: format!("'{field}' must be a finite number"),
                });
            }
            Ok(Some(canonical_f64(num)))
        }
    }
}

fn optional_strict_str<'a>(
    question_key: &str,
    obj: &'a Map<String, Value>,
    field: &str,
) -> Result<Option<&'a str>, InterpreterError> {
    match obj.get(field) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.as_str())),
        Some(_) => Err(InterpreterError::DecisionValidation {
            question_key: question_key.to_string(),
            message: format!("'{field}' must be a string"),
        }),
    }
}

fn parse_http_decision_answer(
    question: &DecisionQuestion,
    model_id: &str,
    raw: &Value,
) -> Result<DecisionResult, InterpreterError> {
    match &question.kind {
        DecisionQuestionKind::Noul => {
            if let Some(p) = raw.as_f64() {
                return DecisionResult::noul(
                    &question.key,
                    &question.schema_version,
                    model_id,
                    canonical_f64(p),
                );
            }
            let obj = raw
                .as_object()
                .ok_or_else(|| InterpreterError::DecisionValidation {
                    question_key: question.key.clone(),
                    message: "noul answer must be a number or JSON object".to_string(),
                })?;

            let prob_field = optional_strict_f64(&question.key, obj, "probability")?;
            let noul_field = optional_strict_f64(&question.key, obj, "noul")?;
            let yes_field = optional_strict_f64(&question.key, obj, "yes")?;
            let no_field = optional_strict_f64(&question.key, obj, "no")?;
            let conf_field = optional_strict_f64(&question.key, obj, "confidence")?;
            let outcome_field = optional_strict_str(&question.key, obj, "outcome")?;
            let answer_field = optional_strict_str(&question.key, obj, "answer")?;

            let probs = parse_probabilities_map(&question.key, obj.get("probabilities"))?;
            for (k, &v) in &probs {
                if (k != "yes" && k != "no") || !v.is_finite() || !(0.0..=1.0).contains(&v) {
                    return Err(InterpreterError::DecisionValidation {
                        question_key: question.key.clone(),
                        message: "noul probabilities contain invalid entry".to_string(),
                    });
                }
            }
            if let (Some(&py), Some(&pn)) = (probs.get("yes"), probs.get("no"))
                && ((py + pn) - 1.0).abs() > 1e-2
            {
                return Err(InterpreterError::DecisionValidation {
                    question_key: question.key.clone(),
                    message: "noul probabilities must sum to 1.0".to_string(),
                });
            }

            let probs_yes = probs
                .get("yes")
                .copied()
                .or_else(|| probs.get("no").map(|&pn| canonical_f64(1.0 - pn)));

            let mut explicit_prob: Option<f64> = None;
            for candidate in [prob_field, noul_field, yes_field, probs_yes]
                .into_iter()
                .flatten()
            {
                if !(0.0..=1.0).contains(&candidate) {
                    return Err(InterpreterError::DecisionValidation {
                        question_key: question.key.clone(),
                        message: "noul probability must be in 0.0..=1.0".to_string(),
                    });
                }
                if let Some(prev) = explicit_prob
                    && (prev - candidate).abs() > 1e-2
                {
                    return Err(InterpreterError::DecisionValidation {
                        question_key: question.key.clone(),
                        message: "conflicting noul probability fields".to_string(),
                    });
                }
                explicit_prob = Some(candidate);
            }
            if let Some(pn) = no_field {
                if !(0.0..=1.0).contains(&pn) {
                    return Err(InterpreterError::DecisionValidation {
                        question_key: question.key.clone(),
                        message: "noul 'no' probability must be in 0.0..=1.0".to_string(),
                    });
                }
                let py = canonical_f64(1.0 - pn);
                if let Some(prev) = explicit_prob
                    && (prev - py).abs() > 1e-2
                {
                    return Err(InterpreterError::DecisionValidation {
                        question_key: question.key.clone(),
                        message: "conflicting noul yes/no probability fields".to_string(),
                    });
                }
                explicit_prob = Some(py);
            }

            let outcome_str = match (outcome_field, answer_field) {
                (Some(o), Some(a)) => {
                    if !o.trim().eq_ignore_ascii_case(a.trim()) {
                        return Err(InterpreterError::DecisionValidation {
                            question_key: question.key.clone(),
                            message: "conflicting noul outcome and answer fields".to_string(),
                        });
                    }
                    Some(o)
                }
                (Some(o), None) => Some(o),
                (None, Some(a)) => Some(a),
                (None, None) => None,
            };

            let yes_prob = match (explicit_prob, outcome_str) {
                (Some(p), Some(out)) => {
                    let norm = out.trim().to_ascii_lowercase();
                    if norm != "yes" && norm != "no" {
                        return Err(InterpreterError::DecisionValidation {
                            question_key: question.key.clone(),
                            message: "noul outcome must be 'yes' or 'no'".to_string(),
                        });
                    }
                    let expected = if p >= 0.5 { "yes" } else { "no" };
                    if norm != expected {
                        return Err(InterpreterError::DecisionValidation {
                            question_key: question.key.clone(),
                            message: "noul outcome contradicts yes probability".to_string(),
                        });
                    }
                    p
                }
                (Some(p), None) => p,
                (None, Some(out)) => {
                    let norm = out.trim().to_ascii_lowercase();
                    let conf = conf_field.ok_or_else(|| InterpreterError::DecisionValidation {
                        question_key: question.key.clone(),
                        message: "noul answer with 'outcome' requires finite 'confidence'"
                            .to_string(),
                    })?;
                    match norm.as_str() {
                        "yes" => {
                            if !(0.5..=1.0).contains(&conf) {
                                return Err(InterpreterError::DecisionValidation {
                                    question_key: question.key.clone(),
                                    message: "noul 'yes' confidence must be in 0.5..=1.0"
                                        .to_string(),
                                });
                            }
                            conf
                        }
                        "no" => {
                            if !(conf > 0.5 && conf <= 1.0) {
                                return Err(InterpreterError::DecisionValidation {
                                    question_key: question.key.clone(),
                                    message: "noul 'no' confidence must be in (0.5, 1.0]"
                                        .to_string(),
                                });
                            }
                            canonical_f64((1.0 - conf).clamp(0.0, 1.0))
                        }
                        _ => {
                            return Err(InterpreterError::DecisionValidation {
                                question_key: question.key.clone(),
                                message: "noul outcome must be 'yes' or 'no'".to_string(),
                            });
                        }
                    }
                }
                (None, None) => {
                    return Err(InterpreterError::DecisionValidation {
                        question_key: question.key.clone(),
                        message: "noul answer missing numeric 'probability' or 'outcome'"
                            .to_string(),
                    });
                }
            };

            if let Some(conf) = conf_field {
                let expected_conf = if yes_prob >= 0.5 {
                    yes_prob
                } else {
                    1.0 - yes_prob
                };
                if (conf - expected_conf).abs() > 1e-2 {
                    return Err(InterpreterError::DecisionValidation {
                        question_key: question.key.clone(),
                        message: "noul confidence contradicts yes probability".to_string(),
                    });
                }
            }

            DecisionResult::noul(
                &question.key,
                &question.schema_version,
                model_id,
                canonical_f64(yes_prob),
            )
        }
        DecisionQuestionKind::Choice { options } => {
            let obj = raw
                .as_object()
                .ok_or_else(|| InterpreterError::DecisionValidation {
                    question_key: question.key.clone(),
                    message: "choice answer must be a JSON object".to_string(),
                })?;
            let choice_field = optional_strict_str(&question.key, obj, "choice")?;
            let outcome_field = optional_strict_str(&question.key, obj, "outcome")?;
            let choice = match (choice_field, outcome_field) {
                (Some(c), Some(o)) => {
                    if c != o {
                        return Err(InterpreterError::DecisionValidation {
                            question_key: question.key.clone(),
                            message: "conflicting choice and outcome fields".to_string(),
                        });
                    }
                    c.to_string()
                }
                (Some(c), None) => c.to_string(),
                (None, Some(o)) => o.to_string(),
                (None, None) => {
                    return Err(InterpreterError::DecisionValidation {
                        question_key: question.key.clone(),
                        message: "choice answer missing string 'choice' or 'outcome' field"
                            .to_string(),
                    });
                }
            };
            let mut probabilities =
                parse_probabilities_map(&question.key, obj.get("probabilities"))?;
            let conf_field = optional_strict_f64(&question.key, obj, "confidence")?;
            if !probabilities.is_empty() {
                let mut sum = 0.0_f64;
                for (k, &v) in &probabilities {
                    if !options.iter().any(|opt| opt == k)
                        || !v.is_finite()
                        || !(0.0..=1.0).contains(&v)
                    {
                        return Err(InterpreterError::DecisionValidation {
                            question_key: question.key.clone(),
                            message: "choice probabilities contain invalid entry".to_string(),
                        });
                    }
                    sum += v;
                }
                if sum > 1.0 + 1e-2 {
                    return Err(InterpreterError::DecisionValidation {
                        question_key: question.key.clone(),
                        message: "choice probabilities sum exceeds 1.0".to_string(),
                    });
                }
                let prob_for_choice = *probabilities.get(&choice).ok_or_else(|| {
                    InterpreterError::DecisionValidation {
                        question_key: question.key.clone(),
                        message: "choice probabilities missing chosen option".to_string(),
                    }
                })?;
                if let Some(conf) = conf_field
                    && (conf - prob_for_choice).abs() > 1e-2
                {
                    return Err(InterpreterError::DecisionValidation {
                        question_key: question.key.clone(),
                        message: "choice confidence contradicts probabilities".to_string(),
                    });
                }
            }
            let confidence = match conf_field {
                Some(val) => val,
                None => *probabilities.get(&choice).ok_or_else(|| {
                    InterpreterError::DecisionValidation {
                        question_key: question.key.clone(),
                        message: "choice answer missing 'confidence' and probability".to_string(),
                    }
                })?,
            };
            if probabilities.is_empty()
                && confidence.is_finite()
                && (0.0..=1.0).contains(&confidence)
            {
                probabilities.insert(choice.clone(), canonical_f64(confidence));
            }
            Ok(DecisionResult::choice(
                &question.key,
                &question.schema_version,
                model_id,
                choice,
                canonical_f64(confidence),
                probabilities,
            ))
        }
        DecisionQuestionKind::Score { .. } => {
            let obj = raw
                .as_object()
                .ok_or_else(|| InterpreterError::DecisionValidation {
                    question_key: question.key.clone(),
                    message: "score answer must be a JSON object".to_string(),
                })?;
            let score_val = optional_strict_f64(&question.key, obj, "score")?.ok_or_else(|| {
                InterpreterError::DecisionValidation {
                    question_key: question.key.clone(),
                    message: "score answer missing numeric 'score' field".to_string(),
                }
            })?;
            let probabilities = parse_probabilities_map(&question.key, obj.get("probabilities"))?;
            let confidence = match optional_strict_f64(&question.key, obj, "confidence")? {
                Some(val) => val,
                None => probabilities
                    .values()
                    .copied()
                    .fold(f64::NEG_INFINITY, f64::max),
            };
            if !confidence.is_finite() {
                return Err(InterpreterError::DecisionValidation {
                    question_key: question.key.clone(),
                    message: "score answer missing finite 'confidence'".to_string(),
                });
            }
            Ok(DecisionResult::score(
                &question.key,
                &question.schema_version,
                model_id,
                canonical_f64(score_val),
                canonical_f64(confidence),
                probabilities,
            ))
        }
    }
}

fn sniff_safe_image_mime(bytes: &[u8]) -> Option<&'static str> {
    if bytes.len() >= 8 && &bytes[..8] == b"\x89PNG\r\n\x1a\n" {
        return Some("image/png");
    }
    if bytes.len() >= 3 && bytes[0] == 0xFF && bytes[1] == 0xD8 && bytes[2] == 0xFF {
        return Some("image/jpeg");
    }
    if bytes.len() >= 6 && (&bytes[..6] == b"GIF87a" || &bytes[..6] == b"GIF89a") {
        return Some("image/gif");
    }
    if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return Some("image/webp");
    }
    None
}

fn normalize_safe_image_mime(mime: &str) -> Option<&'static str> {
    match mime.trim().to_ascii_lowercase().as_str() {
        "image/jpeg" | "image/jpg" => Some("image/jpeg"),
        "image/png" => Some("image/png"),
        "image/webp" => Some("image/webp"),
        "image/gif" => Some("image/gif"),
        _ => None,
    }
}

fn read_bounded_image_file(path: &Path) -> Result<Vec<u8>, InterpreterError> {
    let mut opts = OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NONBLOCK);
    }
    let file = opts
        .open(path)
        .map_err(|_| InterpreterError::DecisionEvaluation {
            message: "failed to open decision image for local HTTP triage".to_string(),
        })?;
    let meta = file
        .metadata()
        .map_err(|_| InterpreterError::DecisionEvaluation {
            message: "failed to inspect decision image for local HTTP triage".to_string(),
        })?;
    if !meta.is_file() {
        return Err(InterpreterError::DecisionEvaluation {
            message: "decision image path is not a regular file".to_string(),
        });
    }
    if meta.len() == 0 {
        return Err(InterpreterError::DecisionEvaluation {
            message: "decision image file is empty".to_string(),
        });
    }
    if meta.len() > MAX_DECISION_IMAGE_BYTES as u64 {
        return Err(InterpreterError::DecisionEvaluation {
            message: format!(
                "decision image exceeds HTTP limit of {MAX_DECISION_IMAGE_BYTES} bytes"
            ),
        });
    }
    let mut bytes = Vec::with_capacity((meta.len() as usize).min(256 * 1024));
    file.take(MAX_DECISION_IMAGE_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| InterpreterError::DecisionEvaluation {
            message: "failed to read decision image for local HTTP triage".to_string(),
        })?;
    if bytes.is_empty() {
        return Err(InterpreterError::DecisionEvaluation {
            message: "decision image file is empty".to_string(),
        });
    }
    if bytes.len() > MAX_DECISION_IMAGE_BYTES {
        return Err(InterpreterError::DecisionEvaluation {
            message: format!(
                "decision image exceeds HTTP limit of {MAX_DECISION_IMAGE_BYTES} bytes"
            ),
        });
    }
    Ok(bytes)
}

fn read_all_bounded_decision_images(
    images: &[DecisionImage],
) -> Result<Vec<(String, String)>, InterpreterError> {
    if images.len() > MAX_DECISION_IMAGES {
        return Err(InterpreterError::DecisionEvaluation {
            message: format!(
                "decision image count {} exceeds HTTP limit of {MAX_DECISION_IMAGES}",
                images.len()
            ),
        });
    }
    let mut out = Vec::with_capacity(images.len());
    let mut total_bytes: usize = 0;
    for img in images {
        let (mime, b64) = match img {
            DecisionImage::Path(path) => {
                let bytes = read_bounded_image_file(path)?;
                let mime = sniff_safe_image_mime(&bytes).ok_or_else(|| {
                    InterpreterError::DecisionEvaluation {
                        message: "unsupported or unrecognized decision image format".to_string(),
                    }
                })?;
                total_bytes = total_bytes.saturating_add(bytes.len());
                if total_bytes > MAX_DECISION_TOTAL_IMAGE_BYTES {
                    return Err(InterpreterError::DecisionEvaluation {
                        message: format!(
                            "total decision images exceed HTTP limit of {MAX_DECISION_TOTAL_IMAGE_BYTES} bytes"
                        ),
                    });
                }
                (mime, encode_base64(&bytes))
            }
            DecisionImage::Bytes { bytes, mime_type } => {
                if bytes.is_empty() {
                    return Err(InterpreterError::DecisionEvaluation {
                        message: "decision image bytes are empty".to_string(),
                    });
                }
                if bytes.len() > MAX_DECISION_IMAGE_BYTES {
                    return Err(InterpreterError::DecisionEvaluation {
                        message: format!(
                            "decision image exceeds HTTP limit of {MAX_DECISION_IMAGE_BYTES} bytes"
                        ),
                    });
                }
                let mime = normalize_safe_image_mime(mime_type).ok_or_else(|| {
                    InterpreterError::DecisionEvaluation {
                        message: "unsupported decision image MIME type".to_string(),
                    }
                })?;
                if sniff_safe_image_mime(bytes) != Some(mime) {
                    return Err(InterpreterError::DecisionEvaluation {
                        message: "decision image bytes do not match declared safe image MIME type"
                            .to_string(),
                    });
                }
                total_bytes = total_bytes.saturating_add(bytes.len());
                if total_bytes > MAX_DECISION_TOTAL_IMAGE_BYTES {
                    return Err(InterpreterError::DecisionEvaluation {
                        message: format!(
                            "total decision images exceed HTTP limit of {MAX_DECISION_TOTAL_IMAGE_BYTES} bytes"
                        ),
                    });
                }
                (mime, encode_base64(bytes))
            }
        };
        out.push((mime.to_string(), b64));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn http_decision_rejects_non_loopback_and_control_chars_and_sets_distinct_identity() {
        assert!(HttpDecisionInterpreter::new("http://192.0.2.1:8084", None).is_err());
        assert!(HttpDecisionInterpreter::new("http://user:pass@127.0.0.1:8084", None).is_err());
        assert!(HttpDecisionInterpreter::new("http://127.0.0.1:8084", Some("bad\nmodel")).is_err());

        let default_m = HttpDecisionInterpreter::new("http://127.0.0.1:8084", None).unwrap();
        assert_eq!(default_m.model_id(), "http_triage:default");
        assert!(!default_m.use_systemone);
        assert_eq!(default_m.endpoint.url.path(), "/v1/chat/completions");

        let named = HttpDecisionInterpreter::new(
            "http://127.0.0.1:8084/proxy/v1/systemone",
            Some("  clef-x  "),
        )
        .unwrap();
        assert_eq!(named.model_id(), "http_triage:clef-x");
        assert!(named.use_systemone);
    }

    #[test]
    fn http_decision_parses_strict_noul_choice_score_and_rejects_invalid() {
        let q_noul = DecisionQuestion::noul("clutter", "Is this clutter?");
        let r1 = parse_http_decision_answer(
            &q_noul,
            "http_triage:m",
            &serde_json::json!({"probability": 0.85, "probabilities": null}),
        )
        .unwrap();
        assert_eq!(r1.outcome, "yes");
        assert!((r1.confidence - 0.85).abs() < 1e-9);
        r1.validate_against(&q_noul).unwrap();

        let r2 = parse_http_decision_answer(
            &q_noul,
            "http_triage:m",
            &serde_json::json!({"outcome": "no", "confidence": 0.9}),
        )
        .unwrap();
        assert_eq!(r2.outcome, "no");
        assert!((r2.probabilities["yes"] - 0.1).abs() < 1e-9);
        r2.validate_against(&q_noul).unwrap();

        // Reject outcome="no" at confidence=0.5 (would invert to "yes" in DecisionResult::noul).
        assert!(
            parse_http_decision_answer(
                &q_noul,
                "http_triage:m",
                &serde_json::json!({"outcome": "no", "confidence": 0.5}),
            )
            .is_err()
        );
        // Contradictory outcome vs probability, probabilities sum != 1, mistyped fields, conflicting confidence.
        for bad in [
            serde_json::json!({"outcome": "no", "probability": 0.9}),
            serde_json::json!({"outcome": "no", "confidence": 0.2}),
            serde_json::json!({"probabilities": {"yes": 0.9, "no": 0.9}}),
            serde_json::json!({"probability": 0.9, "probabilities": {"yes": 0.1, "no": 0.9}}),
            serde_json::json!({"probability": 0.9, "confidence": 0.1}),
            serde_json::json!({"probability": "high", "outcome": "yes", "confidence": 0.9}),
            serde_json::json!({"outcome": 123, "probability": 0.9}),
        ] {
            assert!(
                parse_http_decision_answer(&q_noul, "http_triage:m", &bad).is_err(),
                "expected error for {bad}"
            );
        }

        let q_choice = DecisionQuestion::choice(
            "cat",
            "Pick category",
            vec!["invoice".into(), "receipt".into(), "note".into()],
        );
        let rc = parse_http_decision_answer(
            &q_choice,
            "http_triage:m",
            &serde_json::json!({"outcome": "invoice", "confidence": 0.88, "probabilities": null}),
        )
        .unwrap();
        rc.validate_against(&q_choice).unwrap();
        assert_eq!(rc.outcome, "invoice");
        assert_eq!(rc.probabilities["invoice"], 0.88);

        for bad_c in [
            serde_json::json!({"choice": "invoice", "outcome": "receipt", "confidence": 0.9}),
            serde_json::json!({"choice": "invoice", "confidence": 0.95, "probabilities": {"invoice": 0.05, "receipt": 0.95}}),
            serde_json::json!({"choice": "invoice", "confidence": 0.9, "probabilities": {"receipt": 0.99}}),
            serde_json::json!({"choice": "invoice", "confidence": 0.9, "probabilities": {"invoice": 0.9, "receipt": 0.9}}),
        ] {
            assert!(
                parse_http_decision_answer(&q_choice, "http_triage:m", &bad_c).is_err(),
                "expected error for {bad_c}"
            );
        }

        let bad_choice = parse_http_decision_answer(
            &q_choice,
            "http_triage:m",
            &serde_json::json!({"choice": "bogus", "confidence": 0.9}),
        )
        .unwrap();
        assert!(bad_choice.validate_against(&q_choice).is_err());

        // OpenAI Score ignores hallucinated System One `legend` and canonicalizes -0.0.
        let q_score = DecisionQuestion::score("quality", "Rate 0..5", 0.0, 5.0);
        let rs = parse_http_decision_answer(
            &q_score,
            "http_triage:m",
            &serde_json::json!({"score": -0.0, "confidence": 0.8, "legend": {"0": "a", "1": "b"}, "probabilities": null}),
        )
        .unwrap();
        rs.validate_against(&q_score).unwrap();
        assert_eq!(rs.score, Some(0.0));
        assert!(!rs.score.unwrap().is_sign_negative());

        // Question literally named "answers" works in both flat and wrapped envelopes, while
        // non-object "answers" is rejected when no question is named "answers".
        let q_ans = [DecisionQuestion::noul("answers", "Has answers?")];
        let flat = serde_json::json!({"answers": {"probability": 0.8}});
        let flat_resolved =
            resolve_openai_answers_object(flat.as_object().unwrap(), &q_ans).unwrap();
        assert!(flat_resolved.contains_key("answers"));
        let wrapped = serde_json::json!({"answers": {"answers": {"probability": 0.8}}});
        let wrapped_resolved =
            resolve_openai_answers_object(wrapped.as_object().unwrap(), &q_ans).unwrap();
        assert!(wrapped_resolved.contains_key("answers"));
        let bad_wrap = serde_json::json!({"answers": null, "clutter": {"probability": 0.9}});
        assert!(resolve_openai_answers_object(bad_wrap.as_object().unwrap(), &[q_noul]).is_err());

        // Code fence stripping only strips a single outer JSON fence.
        assert_eq!(
            strip_outer_json_fence("```json\n{\"answers\":{\"a\":0.9}}\n```"),
            "{\"answers\":{\"a\":0.9}}"
        );
        assert_eq!(
            strip_outer_json_fence("prose before ```json\n{}\n```"),
            "prose before ```json\n{}\n```"
        );
    }

    #[test]
    fn decision_image_sniffing_mime_matching_and_count_limits_reject_unsafe_inputs() {
        assert_eq!(
            sniff_safe_image_mime(b"\x89PNG\r\n\x1a\nrest"),
            Some("image/png")
        );
        assert_eq!(
            sniff_safe_image_mime(b"\xFF\xD8\xFF\xE0"),
            Some("image/jpeg")
        );
        assert_eq!(sniff_safe_image_mime(b"plain text"), None);

        assert_eq!(normalize_safe_image_mime("IMAGE/JPG"), Some("image/jpeg"));
        assert_eq!(normalize_safe_image_mime("image/svg+xml"), None);
        assert_eq!(normalize_safe_image_mime("text/html;base64"), None);

        // DecisionImage::Bytes rejects non-image payload claiming image/png AND JPEG claiming image/png.
        assert!(
            read_all_bounded_decision_images(&[DecisionImage::from_bytes(
                b"not actually png".to_vec(),
                "image/png"
            )])
            .is_err()
        );
        assert!(
            read_all_bounded_decision_images(&[DecisionImage::from_bytes(
                b"\xFF\xD8\xFF\xE0jpeg".to_vec(),
                "image/png"
            )])
            .is_err()
        );
        // Valid PNG passes without cloning.
        let ok = read_all_bounded_decision_images(&[DecisionImage::from_bytes(
            b"\x89PNG\r\n\x1a\nbody".to_vec(),
            "image/png",
        )])
        .unwrap();
        assert_eq!(ok.len(), 1);
        assert_eq!(ok[0].0, "image/png");

        // Too many images rejected.
        let too_many: Vec<DecisionImage> = (0..=MAX_DECISION_IMAGES)
            .map(|_| DecisionImage::from_bytes(b"\x89PNG\r\n\x1a\nbody".to_vec(), "image/png"))
            .collect();
        assert!(read_all_bounded_decision_images(&too_many).is_err());
    }
}
