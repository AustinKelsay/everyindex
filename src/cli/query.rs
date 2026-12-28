//! `eidx search`, `eidx peek`, and `eidx triage` subcommand handlers.

use super::{
    Cli, CliDecisionKind, CliResult, PeekArgs, SearchArgs, TriageArgs, build_decision_interpreter,
    build_text_interpreter, build_visual_interpreter,
};
use everyindex::catalog::{
    Catalog, DecisionFilter, MediaFilter, PeekRequest, SearchQuery, TriageCandidates,
    TriageOptions, TriageTextInput, parse_date_bound, triage_texts,
};
use everyindex::interpreter::DecisionQuestion;
use everyindex::query_log::QuerySurface;
use std::io::Read;

fn parse_decision_filter_arg(
    raw: &str,
    min_confidence: Option<f64>,
    min_score: Option<f64>,
) -> CliResult<DecisionFilter> {
    let mut filter = DecisionFilter::parse_shorthand(raw)?;
    if let Some(mc) = min_confidence {
        filter = filter.with_min_confidence(mc);
    }
    if let Some(ms) = min_score {
        filter = filter.with_min_score(ms);
    }
    Ok(filter)
}

fn build_cli_decision_question(
    key: &str,
    instructions: &str,
    kind: CliDecisionKind,
    options: &[String],
    min: f64,
    max: f64,
    schema_version: &str,
) -> CliResult<DecisionQuestion> {
    let q = match kind {
        CliDecisionKind::Noul => DecisionQuestion::noul(key, instructions),
        CliDecisionKind::Choice => DecisionQuestion::choice(key, instructions, options.to_vec()),
        CliDecisionKind::Score => DecisionQuestion::score(key, instructions, min, max),
    }
    .with_schema_version(schema_version);
    q.validate()?;
    Ok(q)
}

fn load_triage_messages(source: &str) -> CliResult<Vec<TriageTextInput>> {
    let raw = if source == "-" {
        let mut buf = String::new();
        std::io::stdin().read_to_string(&mut buf)?;
        buf
    } else {
        std::fs::read_to_string(source)?
    };

    let mut messages = Vec::new();
    for (idx, line) in raw.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.starts_with('{') {
            let val: serde_json::Value = serde_json::from_str(trimmed)?;
            let id = val
                .get("id")
                .and_then(serde_json::Value::as_str)
                .map(str::to_string)
                .unwrap_or_else(|| format!("line-{}", idx + 1));
            let text = val
                .get("text")
                .or_else(|| val.get("content"))
                .or_else(|| val.get("body"))
                .and_then(serde_json::Value::as_str)
                .ok_or_else(|| {
                    format!(
                        "JSONL message on line {} missing string 'text' field",
                        idx + 1
                    )
                })?
                .to_string();
            messages.push(TriageTextInput::new(id, text));
        } else {
            messages.push(TriageTextInput::new(
                format!("line-{}", idx + 1),
                trimmed.to_string(),
            ));
        }
    }
    Ok(messages)
}

fn session_label(hit: &serde_json::Value) -> String {
    let harness = hit["harness"].as_str().unwrap_or("archive");
    let evidence = match hit["event"].as_u64() {
        Some(event) => format!(
            "{} event {event}",
            hit["role"].as_str().unwrap_or("archived")
        ),
        None if hit["role"] == "generated_summary"
            || hit["interpretation_kind"] == "generated_summary" =>
        {
            "generated summary".into()
        }
        None => "opening".into(),
    };
    format!("Agent session · {harness} · {evidence}")
}

pub(crate) fn run_search(cli: &Cli, catalog: &mut Catalog, args: &SearchArgs) -> CliResult {
    let mut decision_filters = Vec::with_capacity(args.decision.len());
    for raw in &args.decision {
        decision_filters.push(parse_decision_filter_arg(
            raw,
            args.min_confidence,
            args.min_score,
        )?);
    }

    let now_secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let created_after_ns = match args.after.as_deref() {
        Some(raw) => Some(parse_date_bound(raw, now_secs).ok_or_else(|| {
            format!("invalid --after date '{raw}' (expected YYYY-MM-DD, YYYY-MM, YYYY, 'March 2025', 'last month', or 'yesterday')")
        })?),
        None => None,
    };
    let created_before_ns = match args.before.as_deref() {
        Some(raw) => Some(parse_date_bound(raw, now_secs).ok_or_else(|| {
            format!("invalid --before date '{raw}' (expected YYYY-MM-DD, YYYY-MM, YYYY, 'April 2025', 'last month', or 'today')")
        })?),
        None => None,
    };
    let media_filter = MediaFilter {
        kinds: args.kind.iter().map(|&k| k.into()).collect(),
        has_audio: args.has_audio,
        formats: args.format.clone(),
        min_width: args.min_width,
        min_height: args.min_height,
        created_after_ns,
        created_before_ns,
        place: args
            .place
            .as_deref()
            .map(str::trim)
            .filter(|p| !p.is_empty())
            .map(str::to_string),
    };
    let mut q = match (&args.query, &args.image) {
        (Some(text), None) => SearchQuery::new(text),
        (None, Some(img_path)) => {
            SearchQuery::from_image(img_path).with_exclude_self(!args.include_self)
        }
        (None, None) if !decision_filters.is_empty() => {
            SearchQuery::from_decisions(decision_filters.clone())
        }
        (None, None) if !media_filter.is_empty() || !args.source_kind.is_empty() || args.from.is_some() || args.with.is_some() => {
            SearchQuery::from_media_filter(media_filter.clone())
        }
        _ => {
            return Err(
                "provide a search <QUERY>, --from <PERSON>, --with <PERSON>, --source-kind <KIND>, --image <PATH>, --decision <KEY[=OUTCOME]>, or a media filter (--kind, --has-audio, --format, --min-width, --min-height)".into(),
            );
        }
    }
    .with_source_kinds(args.source_kind.iter().filter_map(everyindex::distill::SearchKind::catalog))
    .with_media_filter(media_filter)
    .with_limit(args.limit)
    .with_max_snippet_chars(args.max_snippet_chars);

    q.from = args.from.clone();
    q.with = args.with.clone();
    if let Some(floor) = args.min_visual_similarity {
        if !floor.is_finite() || !(-1.0..=1.0).contains(&floor) {
            return Err(format!(
                "--min-visual-similarity must be finite in -1.0..=1.0, got {floor}"
            )
            .into());
        }
        q = q.with_min_visual_similarity(floor);
    }

    if args.query.is_some() || args.image.is_some() {
        for filter in decision_filters {
            q = q.with_decision_filter(filter);
        }
    }

    if let Some(ref src) = args.source {
        q = q.with_source(src);
    }

    let requested = args
        .source_kind
        .contains(&everyindex::distill::SearchKind::Distill);
    if !requested || !q.source_kinds.is_empty() {
        // Named peer searches also embed and rerank on the caller.
        if let Some(visual) = build_visual_interpreter(cli)? {
            catalog.set_visual_interpreter(Some(visual));
        }
        catalog.set_text_interpreter(build_text_interpreter(cli)?);
        if cli.rerank_enabled() {
            catalog.set_reranker(super::build_reranker(cli)?, true);
        }
    }

    if let Some(payload) = everyindex::distill::search(
        cli.distill().as_ref(),
        catalog,
        &q,
        args.local_only,
        args.peer.as_deref(),
        requested,
    )? {
        if cli.json {
            println!("{}", serde_json::to_string_pretty(&payload)?);
        } else {
            for warning in ["source_warnings", "peer_warnings"] {
                for w in payload[warning].as_array().into_iter().flatten() {
                    eprintln!(
                        "warning: {}",
                        w.as_str()
                            .or_else(|| w["message"].as_str())
                            .unwrap_or("partial results")
                    );
                }
            }
            if let Some(notice) = payload["archive_notice"].as_str() {
                eprintln!("{notice}");
            }
            let coverage = &payload["distill"];
            let withheld = coverage["withheld"].as_u64().unwrap_or_default();
            let unindexed = coverage["unindexed"].as_u64().unwrap_or_default();
            if withheld > 0 || unindexed > 0 {
                eprintln!(
                    "warning: {withheld} sessions withheld on this page, {unindexed} not yet indexed"
                );
            }
            for hit in payload["matches"].as_array().into_iter().flatten() {
                if hit["media_kind"] == "agent_session" {
                    let title = hit["title"].as_str().unwrap_or_default();
                    let excerpt = hit["snippet"].as_str().unwrap_or_default();
                    println!("[{}] {title}", session_label(hit));
                    if excerpt != title && !excerpt.is_empty() {
                        println!("  {excerpt}");
                    }
                    println!("  {}", hit["locator"].as_str().unwrap_or_default());
                    continue;
                }
                println!(
                    "({}:{}) {} — {}",
                    hit["source_name"].as_str().unwrap_or(""),
                    hit["interpretation_kind"].as_str().unwrap_or(""),
                    hit["locator"].as_str().unwrap_or(""),
                    hit["snippet"].as_str().unwrap_or("")
                );
            }
            if payload["matches"].as_array().is_some_and(Vec::is_empty) {
                println!("No matches.");
            }
        }
        return Ok(());
    }
    let result = everyindex::peer::search(catalog, &q, args.local_only, args.peer.as_deref())?;
    let outcome = &result.outcome;
    if !cli.json {
        for warning in &result.peer_warnings {
            eprintln!("warning: peer {}: {}", warning.peer, warning.message);
        }
    }
    // With the query log on, plain output is numbered and hints at `eidx mark`; off, it is
    // exactly the unnumbered lines.
    let mark_hint = !result.federated && cli.query_log_enabled() && !cli.json;
    if !result.federated
        && let Some(log) = cli.query_log()
    {
        log.log_search(QuerySurface::Cli, &q, outcome);
    }
    let matches = &outcome.matches;
    if !outcome.confident && !matches.is_empty() {
        eprintln!("note: no confident match; showing the closest results");
    }
    if cli.json {
        if result.federated {
            println!("{}", serde_json::to_string_pretty(&result)?);
        } else {
            println!("{}", serde_json::to_string_pretty(matches)?);
        }
    } else if matches.is_empty() {
        println!("No matches.");
    } else {
        for (i, m) in matches.iter().enumerate() {
            let ts_suffix = match (m.start_ms, m.end_ms) {
                (Some(s), Some(e)) => format!(" [{s}ms..{e}ms]"),
                _ => String::new(),
            };
            let number = if mark_hint {
                format!("{}. ", i + 1)
            } else {
                String::new()
            };
            println!(
                "{number}[{:.4}] ({}:{}) {}{} — {}",
                m.score, m.source_name, m.interpretation_kind, m.locator, ts_suffix, m.snippet
            );
        }
        if mark_hint {
            eprintln!("right one? eidx mark <n>  |  nothing right? eidx mark none");
        }
    }
    Ok(())
}

pub(crate) fn run_peek(cli: &Cli, catalog: &Catalog, args: &PeekArgs) -> CliResult {
    let mut req = PeekRequest::new(&args.locator)
        .with_max_chars(args.max_chars)
        .with_offset(args.offset)
        .with_keyframe_max_dim(args.keyframe_max_dim);
    if let Some(seg_id) = args.segment {
        req = req.with_segment_id(seg_id);
    }
    if args.keyframe {
        req = req.with_keyframe();
    }
    if args.transcript {
        req = req.with_transcript();
    }
    if args.decisions {
        req = req.with_decisions();
    }

    if let Some(payload) = everyindex::distill::peek(cli.distill().as_ref(), &req)? {
        if cli.json {
            println!("{}", serde_json::to_string_pretty(&payload)?);
        } else {
            eprintln!("{}", payload["archive_notice"].as_str().unwrap_or(""));
            println!(
                "[{}] {}",
                session_label(&payload),
                payload["excerpts"][0]["text"].as_str().unwrap_or("")
            );
        }
        return Ok(());
    }
    let result = everyindex::peer::peek(catalog, &req)?;
    if !req.locator.starts_with("peer://")
        && let Some(log) = cli.query_log()
    {
        log.log_peek(QuerySurface::Cli, &result);
    }
    if cli.json {
        println!("{}", serde_json::to_string_pretty(&result)?);
    } else {
        println!(
            "{} [source={}, kind={}, status={}, bytes={}]",
            result.locator, result.source_name, result.media_kind, result.status, result.size_bytes
        );
        if let Some(summary) = result.media.as_ref().map(|m| m.summary())
            && !summary.is_empty()
        {
            println!("media: {summary}");
        }
        if let Some(message_id) = &result.message_id {
            println!("message_id: {message_id}");
        }
        if let Some(er) = &result.executor_ref {
            println!("executor_ref: {}:{}", er.app, er.id);
        }
        if let Some(seg) = &result.segment {
            println!(
                "segment: id={} index={} range={}ms..{}ms locator={}",
                seg.id, seg.segment_index, seg.start_ms, seg.end_ms, seg.timestamp_locator
            );
        }
        if let Some(kf) = &result.keyframe {
            println!(
                "keyframe: {}x{} {} @ {}ms ({} bytes; pass --json for base64 payload)",
                kf.width, kf.height, kf.mime_type, kf.timestamp_ms, kf.byte_len
            );
        }
        if let Some(tr) = &result.transcript {
            let range_suffix = match (tr.start_ms, tr.end_ms) {
                (Some(s), Some(e)) => format!(" range={s}ms..{e}ms"),
                _ => String::new(),
            };
            println!(
                "--- transcript ({}@{}) [offset={}, total_chars={}, truncated={}{}] ---",
                tr.interpreter_name,
                tr.interpreter_version,
                tr.offset,
                tr.total_chars,
                tr.truncated,
                range_suffix
            );
            println!("{}", tr.text);
        }
        for dec in &result.decisions {
            println!(
                "decision: {}@v{} ({}, {}) = {} [confidence={:.4}]",
                dec.question_key,
                dec.schema_version,
                dec.model_id,
                dec.decision_type,
                dec.outcome,
                dec.confidence
            );
        }
        for ex in result.excerpts {
            if result.transcript.is_some() && ex.kind == "transcript" {
                continue;
            }
            println!(
                "--- {} ({}@{}) [offset={}, total_chars={}, truncated={}] ---",
                ex.kind,
                ex.interpreter_name,
                ex.interpreter_version,
                ex.offset,
                ex.total_chars,
                ex.truncated
            );
            println!("{}", ex.text);
        }
    }
    Ok(())
}

pub(crate) fn run_triage_messages(cli: &Cli, args: &TriageArgs, msg_source: &str) -> CliResult {
    let q = build_cli_decision_question(
        &args.question,
        &args.instructions,
        args.kind,
        &args.options,
        args.min,
        args.max,
        &args.schema_version,
    )?;
    let msgs = load_triage_messages(msg_source)?;
    let interpreter = build_decision_interpreter(cli)?;
    let mut opts = TriageOptions::default().with_persist(false);
    if let Some(ref exp) = args.expect {
        opts = opts.with_expected_outcome(exp);
    }
    if let Some(mc) = args.min_confidence {
        opts = opts.with_min_confidence(mc);
    }
    if let Some(ms) = args.min_score {
        opts = opts.with_min_score(ms);
    }
    if let Some(k) = args.top {
        opts = opts.with_top_k(k);
    }

    let report = triage_texts(&msgs, std::slice::from_ref(&q), interpreter.as_ref(), &opts)?;
    if cli.json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        println!(
            "Triaged {} messages -> {} selected:",
            report.evaluated,
            report.selected.len()
        );
        for item in &report.selected {
            let summary = item
                .decisions
                .iter()
                .map(|d| format!("{}={} ({:.2})", d.question_key, d.outcome, d.confidence))
                .collect::<Vec<_>>()
                .join(", ");
            println!(
                "[{:.4}] {} ({}) — {}",
                item.priority_score, item.id, summary, item.text
            );
        }
    }
    Ok(())
}

pub(crate) fn run_triage_catalog(cli: &Cli, catalog: &mut Catalog, args: &TriageArgs) -> CliResult {
    if let Some(visual) = build_visual_interpreter(cli)? {
        catalog.set_visual_interpreter(Some(visual));
    }
    catalog.set_text_interpreter(build_text_interpreter(cli)?);
    let q = build_cli_decision_question(
        &args.question,
        &args.instructions,
        args.kind,
        &args.options,
        args.min,
        args.max,
        &args.schema_version,
    )?;

    let candidates = if !args.locators.is_empty() {
        TriageCandidates::Locators(args.locators.clone())
    } else if let Some(ref query_text) = args.query {
        TriageCandidates::Query {
            text: query_text.clone(),
            source: args.source.clone(),
            limit: args.limit,
        }
    } else if args.all || args.source.is_some() {
        TriageCandidates::Active {
            source: args.source.clone(),
            limit: args.limit,
        }
    } else {
        return Err(
            "specify --query <TEXT>, --locator <PATH>, --all, --source <NAME>, or --messages <PATH>"
                .into(),
        );
    };

    let interpreter = build_decision_interpreter(cli)?;
    let mut opts = TriageOptions::default().with_persist(!args.no_persist);
    if let Some(ref exp) = args.expect {
        opts = opts.with_expected_outcome(exp);
    }
    if let Some(mc) = args.min_confidence {
        opts = opts.with_min_confidence(mc);
    }
    if let Some(ms) = args.min_score {
        opts = opts.with_min_score(ms);
    }
    if let Some(k) = args.top {
        opts = opts.with_top_k(k);
    }

    let report = catalog.triage(
        &candidates,
        std::slice::from_ref(&q),
        interpreter.as_ref(),
        &opts,
    )?;
    if cli.json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        println!(
            "Triaged {} catalog candidates -> {} selected:",
            report.evaluated,
            report.selected.len()
        );
        for item in &report.selected {
            let summary = item
                .decisions
                .iter()
                .map(|d| format!("{}={} ({:.2})", d.question_key, d.outcome, d.confidence))
                .collect::<Vec<_>>()
                .join(", ");
            println!(
                "[{:.4}] ({}) {} — {}",
                item.priority_score, summary, item.matched.locator, item.matched.snippet
            );
        }
    }
    Ok(())
}
