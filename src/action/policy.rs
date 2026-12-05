//! Configurable ApprovalPolicy for Action plans (ADR 0005).
//!
//! Defaults to `confirm-all` (every Action requires explicit Owner confirmation)
//! while supporting opt-in auto-approve rules keyed by ActionKind, Source,
//! destination prefix, and stored Decision confidence/outcome thresholds.

use crate::action::{ActionApprovalStatus, ActionError, ActionKind, normalize_locator};
use crate::catalog::StoredDecision;
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalMode {
    #[default]
    ConfirmAll,
    AutoRules,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DecisionRequirement {
    pub question_key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_outcome: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_confidence: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_score: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schema_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_id: Option<String>,
}

impl DecisionRequirement {
    pub fn new(question_key: impl Into<String>) -> Self {
        Self {
            question_key: question_key.into(),
            expected_outcome: None,
            min_confidence: None,
            min_score: None,
            schema_version: None,
            model_id: None,
        }
    }

    pub fn with_expected_outcome(mut self, outcome: impl Into<String>) -> Self {
        self.expected_outcome = Some(outcome.into());
        self
    }

    pub fn with_min_confidence(mut self, min_confidence: f64) -> Self {
        self.min_confidence = Some(min_confidence);
        self
    }

    pub fn with_min_score(mut self, min_score: f64) -> Self {
        self.min_score = Some(min_score);
        self
    }

    pub fn with_schema_version(mut self, schema_version: impl Into<String>) -> Self {
        self.schema_version = Some(schema_version.into());
        self
    }

    pub fn with_model_id(mut self, model_id: impl Into<String>) -> Self {
        self.model_id = Some(model_id.into());
        self
    }

    pub fn matches(&self, decision: &StoredDecision) -> bool {
        if decision.question_key != self.question_key {
            return false;
        }
        if let Some(ref expected) = self.expected_outcome
            && &decision.outcome != expected
        {
            return false;
        }
        if let Some(min_conf) = self.min_confidence
            && decision.confidence < min_conf
        {
            return false;
        }
        if let Some(min_score) = self.min_score {
            match decision.score {
                Some(val) if val >= min_score => {}
                _ => return false,
            }
        }
        if let Some(ref sv) = self.schema_version
            && &decision.schema_version != sv
        {
            return false;
        }
        if let Some(ref mid) = self.model_id
            && &decision.model_id != mid
        {
            return false;
        }
        true
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AutoApproveRule {
    pub name: String,
    /// Allowed reversible ActionKinds for this rule; empty means any reversible kind.
    #[serde(default, alias = "action_kind")]
    pub action_kinds: Vec<ActionKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub destination_prefix: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decision: Option<DecisionRequirement>,
}

impl AutoApproveRule {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            action_kinds: Vec::new(),
            source_name: None,
            destination_prefix: None,
            decision: None,
        }
    }

    pub fn with_action_kind(mut self, kind: ActionKind) -> Self {
        if !self.action_kinds.contains(&kind) {
            self.action_kinds.push(kind);
        }
        self
    }

    pub fn with_source_name(mut self, source_name: impl Into<String>) -> Self {
        self.source_name = Some(source_name.into());
        self
    }

    pub fn with_destination_prefix(mut self, prefix: impl AsRef<Path>) -> Self {
        self.destination_prefix = Some(prefix.as_ref().to_string_lossy().into_owned());
        self
    }

    pub fn with_decision(mut self, requirement: DecisionRequirement) -> Self {
        self.decision = Some(requirement);
        self
    }

    pub fn matches(
        &self,
        kind: ActionKind,
        source_name: &str,
        after_locator: &str,
        decisions: &[StoredDecision],
    ) -> bool {
        if !self.action_kinds.is_empty() && !self.action_kinds.contains(&kind) {
            return false;
        }
        if let Some(ref required_source) = self.source_name
            && required_source != source_name
        {
            return false;
        }
        if let Some(ref prefix) = self.destination_prefix {
            let norm_prefix = normalize_locator(prefix);
            let norm_target = normalize_locator(after_locator);
            if norm_prefix.starts_with("rclone://") || norm_prefix.starts_with("photos://") {
                let prefix_trimmed = norm_prefix.trim_end_matches('/');
                if norm_target != prefix_trimmed
                    && !norm_target.starts_with(&format!("{prefix_trimmed}/"))
                {
                    return false;
                }
            } else if !Path::new(&norm_target).starts_with(Path::new(&norm_prefix)) {
                return false;
            }
        }
        if let Some(ref req) = self.decision
            && !decisions.iter().any(|d| req.matches(d))
        {
            return false;
        }
        true
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ApprovalPolicy {
    pub mode: ApprovalMode,
    pub auto_approve_rules: Vec<AutoApproveRule>,
}

impl Default for ApprovalPolicy {
    fn default() -> Self {
        Self::confirm_all()
    }
}

#[derive(Debug, Deserialize)]
struct RawApprovalPolicy {
    #[serde(default)]
    mode: Option<ApprovalMode>,
    #[serde(default)]
    auto_approve_rules: Vec<AutoApproveRule>,
}

impl<'de> Deserialize<'de> for ApprovalPolicy {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let raw = RawApprovalPolicy::deserialize(deserializer)?;
        let mode = match raw.mode {
            Some(m) => m,
            None if !raw.auto_approve_rules.is_empty() => ApprovalMode::AutoRules,
            None => ApprovalMode::ConfirmAll,
        };
        Ok(Self {
            mode,
            auto_approve_rules: raw.auto_approve_rules,
        })
    }
}

impl ApprovalPolicy {
    /// Strict default policy: every Action requires explicit Owner confirmation.
    pub fn confirm_all() -> Self {
        Self {
            mode: ApprovalMode::ConfirmAll,
            auto_approve_rules: Vec::new(),
        }
    }

    /// Opt-in policy allowing Actions that match one of the configured rules to auto-approve.
    pub fn with_auto_rules(rules: Vec<AutoApproveRule>) -> Self {
        Self {
            mode: ApprovalMode::AutoRules,
            auto_approve_rules: rules,
        }
    }

    pub fn evaluate_action(
        &self,
        kind: ActionKind,
        source_name: &str,
        after_locator: &str,
        decisions: &[StoredDecision],
    ) -> (ActionApprovalStatus, Option<String>) {
        if self.mode == ApprovalMode::ConfirmAll {
            return (ActionApprovalStatus::RequiresConfirmation, None);
        }
        for rule in &self.auto_approve_rules {
            if rule.matches(kind, source_name, after_locator, decisions) {
                return (
                    ActionApprovalStatus::AutoApproved,
                    Some(rule.name.clone()),
                );
            }
        }
        (ActionApprovalStatus::RequiresConfirmation, None)
    }

    pub fn from_json_str(raw: &str) -> Result<Self, ActionError> {
        serde_json::from_str(raw).map_err(|err| ActionError::InvalidPolicy(err.to_string()))
    }

    pub fn from_toml_str(raw: &str) -> Result<Self, ActionError> {
        parse_policy_toml(raw)
    }

    pub fn load_from_path(path: impl AsRef<Path>) -> Result<Self, ActionError> {
        let path = path.as_ref();
        let raw = std::fs::read_to_string(path)?;
        let is_toml = path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("toml"));
        if is_toml {
            Self::from_toml_str(&raw)
        } else if raw.trim_start().starts_with('{') {
            Self::from_json_str(&raw)
        } else {
            Self::from_toml_str(&raw)
        }
    }
}

fn parse_policy_toml(raw: &str) -> Result<ApprovalPolicy, ActionError> {
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Section {
        Root,
        Rule,
        RuleDecision,
    }

    let mut mode: Option<ApprovalMode> = None;
    let mut rules: Vec<AutoApproveRule> = Vec::new();
    let mut section = Section::Root;

    for (idx, line) in raw.lines().enumerate() {
        let line_no = idx + 1;
        let stripped = strip_toml_comment(line).trim();
        if stripped.is_empty() {
            continue;
        }
        if stripped == "[[auto_approve_rules]]" {
            rules.push(AutoApproveRule::new(format!("rule-{}", rules.len() + 1)));
            section = Section::Rule;
            continue;
        }
        if stripped == "[auto_approve_rules.decision]" {
            let rule = rules.last_mut().ok_or_else(|| {
                ActionError::InvalidPolicy(format!(
                    "line {line_no}: [auto_approve_rules.decision] must follow [[auto_approve_rules]]"
                ))
            })?;
            if rule.decision.is_none() {
                rule.decision = Some(DecisionRequirement::new(""));
            }
            section = Section::RuleDecision;
            continue;
        }
        if stripped.starts_with('[') {
            return Err(ActionError::InvalidPolicy(format!(
                "line {line_no}: unsupported TOML section '{stripped}'"
            )));
        }

        let (key, val) = stripped.split_once('=').ok_or_else(|| {
            ActionError::InvalidPolicy(format!("line {line_no}: expected 'key = value'"))
        })?;
        let key = key.trim();
        let val = val.trim();

        match section {
            Section::Root => match key {
                "mode" => {
                    let s = parse_toml_string(val, line_no)?;
                    mode = Some(match s.as_str() {
                        "confirm_all" | "confirm-all" => ApprovalMode::ConfirmAll,
                        "auto_rules" | "auto-rules" => ApprovalMode::AutoRules,
                        other => {
                            return Err(ActionError::InvalidPolicy(format!(
                                "line {line_no}: unknown approval mode '{other}'"
                            )));
                        }
                    });
                }
                other => {
                    return Err(ActionError::InvalidPolicy(format!(
                        "line {line_no}: unknown root policy key '{other}'"
                    )));
                }
            },
            Section::Rule => {
                let rule = rules.last_mut().expect("section Rule implies rule exists");
                match key {
                    "name" => rule.name = parse_toml_string(val, line_no)?,
                    "action_kind" => {
                        let s = parse_toml_string(val, line_no)?;
                        let kind = ActionKind::parse(&s)?;
                        rule.action_kinds.push(kind);
                    }
                    "action_kinds" => {
                        let items = parse_toml_string_array(val, line_no)?;
                        for s in items {
                            rule.action_kinds.push(ActionKind::parse(&s)?);
                        }
                    }
                    "source_name" => rule.source_name = Some(parse_toml_string(val, line_no)?),
                    "destination_prefix" => {
                        rule.destination_prefix = Some(parse_toml_string(val, line_no)?)
                    }
                    other => {
                        return Err(ActionError::InvalidPolicy(format!(
                            "line {line_no}: unknown auto_approve_rules key '{other}'"
                        )));
                    }
                }
            }
            Section::RuleDecision => {
                let dec = rules
                    .last_mut()
                    .and_then(|r| r.decision.as_mut())
                    .expect("section RuleDecision implies decision exists");
                match key {
                    "question_key" => dec.question_key = parse_toml_string(val, line_no)?,
                    "expected_outcome" => {
                        dec.expected_outcome = Some(parse_toml_string(val, line_no)?)
                    }
                    "min_confidence" => {
                        let n: f64 = val.parse().map_err(|_| {
                            ActionError::InvalidPolicy(format!(
                                "line {line_no}: invalid float '{val}' for min_confidence"
                            ))
                        })?;
                        dec.min_confidence = Some(n);
                    }
                    "min_score" => {
                        let n: f64 = val.parse().map_err(|_| {
                            ActionError::InvalidPolicy(format!(
                                "line {line_no}: invalid float '{val}' for min_score"
                            ))
                        })?;
                        dec.min_score = Some(n);
                    }
                    "schema_version" => {
                        dec.schema_version = Some(parse_toml_string(val, line_no)?)
                    }
                    "model_id" => dec.model_id = Some(parse_toml_string(val, line_no)?),
                    other => {
                        return Err(ActionError::InvalidPolicy(format!(
                            "line {line_no}: unknown decision requirement key '{other}'"
                        )));
                    }
                }
            }
        }
    }

    for rule in &rules {
        if let Some(ref dec) = rule.decision
            && dec.question_key.trim().is_empty()
        {
            return Err(ActionError::InvalidPolicy(format!(
                "rule '{}' has a decision block without question_key",
                rule.name
            )));
        }
    }

    let resolved_mode = match mode {
        Some(m) => m,
        None if !rules.is_empty() => ApprovalMode::AutoRules,
        None => ApprovalMode::ConfirmAll,
    };

    Ok(ApprovalPolicy {
        mode: resolved_mode,
        auto_approve_rules: rules,
    })
}

fn strip_toml_comment(line: &str) -> &str {
    let mut in_double = false;
    let mut in_single = false;
    let mut escaped = false;
    for (idx, ch) in line.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if in_double {
            if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_double = false;
            }
            continue;
        }
        if in_single {
            if ch == '\'' {
                in_single = false;
            }
            continue;
        }
        match ch {
            '"' => in_double = true,
            '\'' => in_single = true,
            '#' => return &line[..idx],
            _ => {}
        }
    }
    line
}

fn parse_toml_string(val: &str, line_no: usize) -> Result<String, ActionError> {
    let trimmed = val.trim();
    if trimmed.starts_with('"') && trimmed.ends_with('"') && trimmed.len() >= 2 {
        serde_json::from_str::<String>(trimmed).map_err(|err| {
            ActionError::InvalidPolicy(format!("line {line_no}: invalid string literal: {err}"))
        })
    } else if trimmed.starts_with('\'') && trimmed.ends_with('\'') && trimmed.len() >= 2 {
        Ok(trimmed[1..trimmed.len() - 1].to_string())
    } else {
        Err(ActionError::InvalidPolicy(format!(
            "line {line_no}: expected quoted string, got '{trimmed}'"
        )))
    }
}

fn parse_toml_string_array(val: &str, line_no: usize) -> Result<Vec<String>, ActionError> {
    let trimmed = val.trim();
    if !trimmed.starts_with('[') || !trimmed.ends_with(']') {
        return Err(ActionError::InvalidPolicy(format!(
            "line {line_no}: expected array [...], got '{trimmed}'"
        )));
    }
    let inner = trimmed[1..trimmed.len() - 1].trim();
    if inner.is_empty() {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    for elem in inner.split(',') {
        let e = elem.trim();
        if e.is_empty() {
            continue;
        }
        out.push(parse_toml_string(e, line_no)?);
    }
    Ok(out)
}
