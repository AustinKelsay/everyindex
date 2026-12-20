import { execFile } from "node:child_process";
import { promisify } from "node:util";
import { accessSync, constants, statSync } from "node:fs";
import { homedir } from "node:os";
import { isAbsolute, join } from "node:path";
import { hasFilters, parseQueryFilters } from "./filters.ts";
import { parseSearch, parsePeek, type Match } from "./results.ts";

export interface Preferences {
  eidxPath?: string;
  catalogPath?: string;
  enableSemantic?: boolean;
  enableRerank?: boolean;
  enableVisual?: boolean;
  enablePeers?: boolean;
}

export const sources = {
  "": "All",
  "apple-mail": "Mail",
  "apple-messages": "Messages",
  "apple-notes": "Notes",
  "apple-voice-memos": "Voice Memos",
  "apple-photos": "Photos",
  browser: "Browser",
  calendar: "Calendar",
  reminders: "Reminders",
  contacts: "Contacts",
  local: "Local",
};

function absolute(path: string, home = homedir()) {
  if (path.startsWith("~/")) return join(home, path.slice(2));
  if (!isAbsolute(path)) throw new Error("Use an absolute path or ~/ in Everyindex preferences.");
  return path;
}

export function resolveBinary(path?: string, home = homedir()) {
  const candidates = path
    ? [absolute(path, home)]
    : [
        join(home, ".local/bin/eidx"),
        "/opt/homebrew/bin/eidx",
        "/usr/local/bin/eidx",
        ...(process.env.PATH ?? "")
          .split(":")
          .filter(isAbsolute)
          .map((dir) => join(dir, "eidx")),
      ];
  for (const candidate of candidates) {
    try {
      accessSync(candidate, constants.X_OK);
      if (statSync(candidate).isFile()) return candidate;
    } catch {
      // Raycast may have a different PATH from the Owner's terminal.
    }
  }
  throw new Error("Install eidx or set eidx Binary to an executable in Everyindex preferences.");
}

function base({ catalogPath }: Preferences) {
  return catalogPath ? ["--json", "--catalog", absolute(catalogPath)] : ["--json"];
}

export function searchArgs(prefs: Preferences, query: string, source = "") {
  const parsed = parseQueryFilters(query);
  const args = base(prefs);
  if (prefs.enableVisual && parsed.text) args.push("--visual");
  else args.push("--no-visual");
  args.push("search");
  if (!prefs.enablePeers) args.push("--local-only");
  if (source) args.push("--source-kind", source);
  // Use `--flag=value` so user-supplied values starting with `-` cannot be parsed as options.
  if (parsed.from) args.push(`--from=${parsed.from}`);
  if (parsed.with) args.push(`--with=${parsed.with}`);
  if (parsed.after) args.push(`--after=${parsed.after}`);
  if (parsed.before) args.push(`--before=${parsed.before}`);
  for (const fmt of parsed.formats) args.push(`--format=${fmt}`);
  for (const kind of parsed.kinds) args.push(`--kind=${kind}`);
  if (parsed.text) return [...args, "--", parsed.text];
  if (!hasFilters(parsed) && !source) return [...args, "--", query];
  return args;
}

export function peekArgs(prefs: Preferences, match: Match) {
  if (!prefs.enablePeers && (match.peer || match.locator.startsWith("peer://"))) {
    throw new Error("Enable Tailnet peers to inspect this Match.");
  }
  const args = [...base(prefs), "--no-visual", "peek", "--max-chars", "1000", "--transcript"];
  if (match.segment_id !== null) args.push("--segment", String(match.segment_id));
  return [...args, "--", match.locator];
}

const execute = promisify(execFile);

async function run(
  prefs: Preferences,
  args: string[],
  mode: "search" | "peek",
  enableVisual: boolean,
  signal?: AbortSignal,
) {
  const binary = resolveBinary(prefs.eidxPath);
  const enableSemantic = mode === "search" && Boolean(prefs.enableSemantic);
  const enableRerank = mode === "search" && Boolean(prefs.enableRerank);
  const env: NodeJS.ProcessEnv = {
    ...process.env,
    EIDX_QUERY_LOG: "0",
    EIDX_RERANK: enableRerank ? "1" : "0",
    EIDX_SEMANTIC: enableSemantic ? "1" : "0",
  };
  if (!enableVisual) {
    delete env.EIDX_VISUAL;
    delete env.EIDX_VISUAL_URL;
    delete env.EIDX_VISUAL_MODEL;
    for (const key of Object.keys(env)) {
      if (key === "EIDX_CLIPSTRAL" || key.startsWith("EIDX_CLIPSTRAL_")) {
        delete env[key];
      }
    }
  }
  if (!enableSemantic) {
    delete env.EIDX_SEMANTIC_URL;
    delete env.EIDX_SEMANTIC_MODEL;
    delete env.EIDX_OLLAMA_URL;
  }
  if (!enableRerank) {
    delete env.EIDX_RERANK_URL;
    delete env.EIDX_RERANK_MODEL;
    delete env.EIDX_RERANK_CMD;
    delete env.EIDX_RERANK_HELPER;
    delete env.EIDX_RERANK_MODEL_PATH;
    delete env.EIDX_VISUAL_RERANK_MODEL_PATH;
  }
  // Raycast only runs read-only search and peek; speech transcription and triage are never invoked.
  delete env.EIDX_SPEECH_URL;
  delete env.EIDX_SPEECH_MODEL;
  delete env.EIDX_SPEECH_CMD;
  delete env.EIDX_WHISPER_MODEL;
  delete env.EIDX_WHISPER_BIN;
  delete env.EIDX_TRIAGE_URL;
  delete env.EIDX_TRIAGE_MODEL;
  delete env.EIDX_CLEF_MODEL;
  try {
    return await execute(binary, args, {
      env,
      signal,
      shell: false,
      encoding: "utf8",
      maxBuffer: 10 * 1024 * 1024, // Match the peer response budget.
    });
  } catch (error) {
    signal?.throwIfAborted();
    // execFile errors include argv (and therefore the private query).
    const { stderr } = error as { stderr?: string };
    throw new Error(stderr?.trim() || "Could not run eidx. Check the binary and Catalog in preferences.");
  }
}

export async function search(prefs: Preferences, query: string, source = "", signal?: AbortSignal) {
  const args = searchArgs(prefs, query, source);
  const subcommandIdx = args.indexOf("search");
  const enableVisual = Boolean(prefs.enableVisual) && args.slice(0, subcommandIdx).includes("--visual");
  const { stdout, stderr } = await run(prefs, args, "search", enableVisual, signal);
  return parseSearch(stdout, stderr);
}

export async function peek(prefs: Preferences, match: Match, signal?: AbortSignal) {
  const { stdout } = await run(prefs, peekArgs(prefs, match), "peek", false, signal);
  return parsePeek(stdout);
}
