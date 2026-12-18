import { z } from "zod";

const item = z.object({
  item_id: z.int(),
  locator: z.string().min(1),
  relative_path: z.string(),
  source_name: z.string(),
  media_kind: z.enum(["text", "pdf", "image", "video", "audio"]),
});

const match = item.extend({
  peer: z.string().min(1).optional(),
  segment_id: z.int().nullable(),
  segment_index: z.int().optional(),
  start_ms: z.int().optional(),
  end_ms: z.int().optional(),
  interpretation_kind: z.string(),
  score: z.number(),
  snippet: z.string(),
});

const matches = z.array(match);
const search = z.union([
  matches,
  z.object({
    matches,
    confident: z.boolean(),
    peer_warnings: z.array(z.object({ peer: z.string(), message: z.string() })).default([]),
  }),
]);

export type Match = z.infer<typeof match>;
export type SearchResult = ReturnType<typeof parseSearch>;

function decode<T>(schema: z.ZodType<T>, json: string, command: string): T {
  try {
    return schema.parse(JSON.parse(json));
  } catch {
    throw new Error(`Invalid eidx ${command} response. Check your eidx version.`);
  }
}

export function parseSearch(json: string, stderr = "") {
  const result = decode(search, json, "search");
  if (!Array.isArray(result)) return result;
  // Local CLI JSON has no confidence field. Only the stderr note signals a near miss.
  return {
    matches: result,
    confident: stderr.includes("note: no confident match") ? false : undefined,
    peer_warnings: [],
  };
}

// Consume only stored text and metadata. Keyframe bytes and Decisions are never rendered.
const passage = z.object({
  interpreter_name: z.string(),
  interpreter_version: z.string(),
  text: z.string(),
  offset: z.int(),
  total_chars: z.int(),
  truncated: z.boolean(),
});

const peek = item.extend({
  status: z.enum(["active", "stale"]),
  size_bytes: z.number(),
  modified_ms: z.number(),
  message_id: z.string().optional(),
  segment: z
    .object({
      id: z.int(),
      segment_index: z.int(),
      start_ms: z.int(),
      end_ms: z.int(),
      timestamp_locator: z.string(),
    })
    .optional(),
  excerpts: z.array(passage.extend({ kind: z.string() })),
  transcript: passage.extend({ start_ms: z.int().optional(), end_ms: z.int().optional() }).optional(),
});

export type PeekResult = z.infer<typeof peek>;

export function parsePeek(json: string): PeekResult {
  return decode(peek, json, "peek");
}

export function formatTimestamp(ms: number) {
  const seconds = Math.max(0, Math.floor(ms / 1000));
  const minutes = Math.floor(seconds / 60);
  const pad = (n: number) => String(n).padStart(2, "0");
  const prefix = minutes >= 60 ? `${Math.floor(minutes / 60)}:${pad(minutes % 60)}` : minutes;
  return `${prefix}:${pad(seconds % 60)}`;
}

export function segmentTime({ start_ms, end_ms }: { start_ms?: number; end_ms?: number }) {
  if (start_ms !== undefined && end_ms !== undefined) return `${formatTimestamp(start_ms)}–${formatTimestamp(end_ms)}`;
}

// Treat Source and peer text as literal content, including Markdown image syntax.
export function literal(text: string) {
  return text
    .replace(/([\\`*_{}[\]()#+.!|~-])/g, "\\$1")
    .replaceAll("&", "&amp;")
    .replaceAll("<", "&lt;")
    .replaceAll(">", "&gt;");
}

export function detailMarkdown(detail: z.infer<typeof peek>) {
  const { relative_path, source_name, media_kind, status, segment, transcript, excerpts } = detail;
  const when = segmentTime(segment ?? transcript ?? {});
  const sections = [
    `# ${literal(relative_path)}`,
    [literal(source_name), media_kind, when, status === "stale" && "Stale"].filter(Boolean).join(" · "),
  ];
  function append(label: string, part: z.infer<typeof passage>) {
    sections.push(`## ${literal(label)}${part.truncated ? " (truncated)" : ""}`, literal(part.text));
  }
  if (transcript) append("Transcript", transcript);
  for (const excerpt of excerpts) append(excerpt.kind, excerpt);
  if (!transcript && excerpts.length === 0) sections.push("No stored text for this Item.");
  return sections.join("\n\n");
}
