#!/usr/bin/env node
// Offline CI validator for Project Sandwich contracts:
//   - guides/manifest.json (Schema v1)
//   - evals/scorecard.json (Schema v1)
// Zero external dependencies; mirrors project-guides/scripts/validate_manifest.mjs
// and project-evals/scripts/validate_scorecard.mjs.
import fs from 'node:fs';

const COMMIT_RE = /^[0-9a-f]{7,40}$/;
const FORMAT_RE = /^[a-z0-9][a-z0-9-]*$/;
const ISO_RE = /^(\d{4})-(\d{2})-(\d{2})T(\d{2}):(\d{2}):(\d{2})(?:\.\d{1,9})?(?:Z|[+-](\d{2}):(\d{2}))$/;

const isObj = (v) => v !== null && typeof v === 'object' && !Array.isArray(v);
const isNonEmpty = (v) => typeof v === 'string' && v.trim().length > 0;
function isIso(v) {
  if (typeof v !== 'string') return false;
  const m = ISO_RE.exec(v);
  if (!m) return false;
  const [, y, mo, d, hh, mm, ss, oh, om] = m.map(Number);
  if (mo < 1 || mo > 12 || d < 1 || d > 31 || hh > 23 || mm > 59 || ss > 59) return false;
  if (!Number.isNaN(oh) && (oh > 23 || om > 59)) return false;
  const dt = new Date(Date.UTC(y, mo - 1, d));
  if (dt.getUTCFullYear() !== y || dt.getUTCMonth() !== mo - 1 || dt.getUTCDate() !== d) return false;
  return Number.isFinite(Date.parse(v));
}
function isSafePathOrHttps(v) {
  if (typeof v !== 'string' || !v.length || v !== v.trim() || /[\x00-\x1f\x7f]/.test(v)) return false;
  if (v.startsWith('https://')) {
    try { const u = new URL(v); return u.protocol === 'https:' && u.hostname.length > 0; } catch { return false; }
  }
  if (v.startsWith('/') || v.includes('\\') || /^[a-zA-Z][a-zA-Z0-9+.-]*:/.test(v)) return false;
  return v.split('/').every((seg) => seg.length > 0 && seg !== '.' && seg !== '..');
}

function validateManifest(obj) {
  const allowed = new Set(['schema', 'project', 'commit', 'builtAt', 'qaPassed', 'formats', 'guideCount', 'entry', 'video', 'summary']);
  const errors = [];
  if (!isObj(obj)) return ['Manifest root must be a JSON object'];
  for (const k of Object.keys(obj)) if (!allowed.has(k)) errors.push(`Unknown field: "${k}"`);
  if (obj.schema !== 1) errors.push('schema must be 1');
  if (!isNonEmpty(obj.project)) errors.push('project must be non-empty string');
  if (typeof obj.commit !== 'string' || !COMMIT_RE.test(obj.commit)) errors.push('commit must be 7-40 lowercase hex chars');
  if (!isIso(obj.builtAt)) errors.push('builtAt must be ISO 8601 datetime with timezone');
  if (typeof obj.qaPassed !== 'boolean') errors.push('qaPassed must be boolean');
  if (!Array.isArray(obj.formats) || !obj.formats.length) errors.push('formats must be non-empty array');
  else {
    const seen = new Set();
    for (const f of obj.formats) {
      if (typeof f !== 'string' || !FORMAT_RE.test(f)) errors.push(`invalid format "${f}"`);
      else if (seen.has(f)) errors.push(`duplicate format "${f}"`);
      else seen.add(f);
    }
  }
  if (obj.guideCount !== undefined && (!Number.isInteger(obj.guideCount) || obj.guideCount < 1)) errors.push('guideCount must be integer >= 1');
  if (obj.entry !== undefined && !isSafePathOrHttps(obj.entry)) errors.push('entry must be safe relative path or https URL');
  if (obj.video !== undefined && !isSafePathOrHttps(obj.video)) errors.push('video must be safe relative path or https URL');
  if (obj.summary !== undefined && !isNonEmpty(obj.summary)) errors.push('summary must be non-empty string');
  return errors;
}

function validateScorecard(obj) {
  const allowed = new Set(['schema', 'project', 'commit', 'evaluatedAt', 'status', 'summary', 'environment', 'gates', 'metrics', 'reportPath']);
  const errors = [];
  if (!isObj(obj)) return ['Scorecard root must be a JSON object'];
  for (const k of Object.keys(obj)) if (!allowed.has(k)) errors.push(`Unknown field: "${k}"`);
  if (obj.schema !== 1) errors.push('schema must be 1');
  if (!isNonEmpty(obj.project)) errors.push('project must be non-empty string');
  if (typeof obj.commit !== 'string' || !COMMIT_RE.test(obj.commit)) errors.push('commit must be 7-40 lowercase hex chars');
  if (!isIso(obj.evaluatedAt)) errors.push('evaluatedAt must be ISO 8601 datetime with timezone');
  if (!['pass', 'fail', 'warn'].includes(obj.status)) errors.push('status must be pass, fail, or warn');
  if (obj.summary !== undefined && !isNonEmpty(obj.summary)) errors.push('summary must be non-empty string');
  if (obj.environment !== undefined && !isNonEmpty(obj.environment)) errors.push('environment must be non-empty string');
  if (obj.gates !== undefined) {
    if (!isObj(obj.gates)) errors.push('gates must be object');
    else {
      for (const k of Object.keys(obj.gates)) if (!['passed', 'failed'].includes(k)) errors.push(`Unknown gates field "${k}"`);
      if (!Number.isInteger(obj.gates.passed) || obj.gates.passed < 0) errors.push('gates.passed must be int >= 0');
      if (!Number.isInteger(obj.gates.failed) || obj.gates.failed < 0) errors.push('gates.failed must be int >= 0');
      if (obj.gates.failed > 0 && obj.status !== 'fail') errors.push('status must be fail when gates.failed > 0');
    }
  }
  if (obj.metrics !== undefined) {
    if (!Array.isArray(obj.metrics)) errors.push('metrics must be array of [key, value] pairs');
    else {
      const seen = new Set();
      for (const pair of obj.metrics) {
        if (!Array.isArray(pair) || pair.length !== 2) { errors.push('metric must be [key, value]'); continue; }
        const [k, v] = pair;
        if (!isNonEmpty(k)) errors.push('metric key must be non-empty string');
        else if (seen.has(k)) errors.push(`duplicate metric key "${k}"`);
        else seen.add(k);
        if (!(typeof v === 'number' && Number.isFinite(v)) && !isNonEmpty(v)) errors.push(`invalid metric value for "${k}"`);
      }
    }
  }
  if (obj.reportPath !== undefined && !isSafePathOrHttps(obj.reportPath)) errors.push('reportPath must be safe relative path or https URL');
  return errors;
}

const [manifestPath = 'guides/manifest.json', scorecardPath = 'evals/scorecard.json'] = process.argv.slice(2);
let failed = false;
for (const [label, p, fn] of [
  ['manifest', manifestPath, validateManifest],
  ['scorecard', scorecardPath, validateScorecard],
]) {
  const parsed = JSON.parse(fs.readFileSync(p, 'utf8'));
  const errs = fn(parsed);
  if (errs.length) {
    console.error(`FAIL ${p} (${label}):\n  - ${errs.join('\n  - ')}`);
    failed = true;
  } else {
    console.log(`OK ${p} (project=${parsed.project}, commit=${parsed.commit.slice(0, 8)})`);
  }
}
if (failed) process.exit(1);
