//! Typed non-generative Decision model interpreter contract (ADR 0003).
//!
//! Matches Cloudflare Clef / Jev System One (`/v1/systemone`) semantics:
//! - `Noul` (yes/no calibrated probability)
//! - `Choice` (mutually exclusive declared options with calibrated probabilities)
//! - `Score` (bounded numeric scale with calibrated confidence)

use crate::interpreter::{InterpreterError, encode_base64};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, HashSet};
use std::fmt;
use std::path::PathBuf;
use std::time::Duration;

pub const DEFAULT_OLLAMA_URL: &str = "http://127.0.0.1:11434";
pub const DEFAULT_CLEF_MODEL: &str = "clef-flash";
pub const DEFAULT_DECISION_SCHEMA_VERSION: &str = "1";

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
                        message: format!("response missing answer for question '{}'", q.key),
                    })?;
            let result = parse_systemone_answer(q, &self.model_id, raw_answer)?;
            result.validate_against(q)?;
            results.push(result);
        }

        validate_decision_results(questions, &results)?;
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
        map.insert(k.clone(), p);
    }
    Ok(map)
}
