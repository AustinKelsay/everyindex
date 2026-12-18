import {
  Action,
  ActionPanel,
  Detail,
  Icon,
  List,
  Toast,
  getPreferenceValues,
  open,
  showInFinder,
  showToast,
} from "@raycast/api";
import { useEffect, useState } from "react";
import { basename } from "node:path";
import { peek, search, sources, type Preferences } from "./client.ts";
import { verifiedPath } from "./files.ts";
import { parseQueryFilters } from "./filters.ts";
import { deepLink } from "./links.ts";
import { request } from "./requests.ts";
import {
  detailMarkdown,
  formatTimestamp,
  literal,
  segmentTime,
  type Match,
  type PeekResult,
  type SearchResult,
} from "./results.ts";

const icons = {
  text: Icon.TextDocument,
  pdf: Icon.Document,
  image: Icon.Image,
  video: Icon.FilmStrip,
  audio: Icon.Waveform,
};

function MatchActions({
  match,
  detail,
  inspect = false,
}: {
  match: Match;
  detail?: PeekResult;
  inspect?: boolean;
}) {
  const [path, setPath] = useState<string>();
  useEffect(() => {
    setPath(undefined);
    return request(
      (signal) => verifiedPath(match, signal),
      setPath,
      () => setPath(undefined),
    );
  }, [match]);

  async function perform(action: (path: string) => Promise<void>) {
    const current = await verifiedPath(match);
    if (!current || current !== path) {
      setPath(undefined);
      await showToast({ style: Toast.Style.Failure, title: "File is no longer available locally" });
      return;
    }
    await action(current);
  }

  async function openLink(url: string) {
    try {
      await open(url);
    } catch {
      await showToast({ style: Toast.Style.Failure, title: "Could not open link" });
    }
  }

  const link = deepLink(match, detail);
  const isMediaSegment =
    (match.media_kind === "video" || match.media_kind === "audio") &&
    (detail?.segment !== undefined || match.segment_id !== null);
  const startMs = isMediaSegment ? (detail?.segment?.start_ms ?? match.start_ms) : undefined;
  const timestampLabel = startMs !== undefined ? formatTimestamp(startMs) : undefined;

  return (
    <ActionPanel>
      {inspect && <Action.Push title="Inspect" icon={Icon.Eye} target={<Peek match={match} />} />}
      {!inspect && link && <Action title={link.title} icon={Icon.ArrowNe} onAction={() => openLink(link.url)} />}
      <Action.CopyToClipboard
        title="Copy Locator"
        content={match.locator}
        shortcut={{ modifiers: ["cmd"], key: "c" }}
      />
      {!inspect && link?.copyUrl && (
        <Action.CopyToClipboard
          title="Copy URL"
          content={link.copyUrl}
          shortcut={{ modifiers: ["cmd", "shift"], key: "u" }}
        />
      )}
      {!inspect && timestampLabel && (
        <Action.CopyToClipboard
          title={`Copy Timestamp (${timestampLabel})`}
          content={timestampLabel}
          shortcut={{ modifiers: ["cmd", "shift"], key: "t" }}
        />
      )}
      {inspect && link && <Action title={link.title} icon={Icon.ArrowNe} onAction={() => openLink(link.url)} />}
      {path && <Action title="Reveal in Finder" icon={Icon.Finder} onAction={() => perform(showInFinder)} />}
      {path && <Action title="Open" icon={Icon.ArrowNe} onAction={() => perform(open)} />}
    </ActionPanel>
  );
}

function Peek({ match }: { match: Match }) {
  const [detail, setDetail] = useState<PeekResult>();
  const [error, setError] = useState<string>();
  useEffect(() => {
    setDetail(undefined);
    setError(undefined);
    const prefs = getPreferenceValues<Preferences>();
    return request(
      (signal) => peek(prefs, match, signal),
      setDetail,
      setError,
    );
  }, [match]);
  const markdown = detail
    ? detailMarkdown(detail)
    : error
      ? `# Peek unavailable\n\n${literal(error)}`
      : undefined;
  return (
    <Detail
      navigationTitle={match.peer ?? match.source_name}
      isLoading={!markdown}
      markdown={markdown}
      actions={<MatchActions match={match} detail={detail} />}
    />
  );
}

function MatchRow({ match }: { match: Match }) {
  const timestamp = segmentTime(match);
  return (
    <List.Item
      icon={icons[match.media_kind]}
      title={basename(match.relative_path) || match.source_name}
      subtitle={match.snippet.replace(/\s+/g, " ").trim()}
      accessories={[
        ...(timestamp ? [{ text: timestamp }] : []),
        { text: match.source_name },
        { tag: match.media_kind },
        ...(match.peer ? [{ tag: match.peer, tooltip: "Tailnet peer" }] : []),
      ]}
      actions={<MatchActions match={match} inspect />}
    />
  );
}

export default function Search() {
  const [query, setQuery] = useState("");
  const [source, setSource] = useState("");
  const [result, setResult] = useState<SearchResult>();
  const [error, setError] = useState<string>();
  useEffect(() => {
    setResult(undefined);
    setError(undefined);
    if (!query) return;
    const prefs = getPreferenceValues<Preferences>();
    return request((signal) => search(prefs, query, source, signal), setResult, setError, 200);
  }, [query, source]);

  const parsed = parseQueryFilters(query);
  const filters = parsed.summary.join(" · ");
  const warnings = result?.peer_warnings.map((w) => `${w.peer}: ${w.message}`).join(" · ");
  const subtitle = [filters, warnings].filter(Boolean).join(" · ") || undefined;
  const loading = !!query && !result && !error;
  return (
    <List
      filtering={false}
      isLoading={loading}
      searchBarPlaceholder="Search Everyindex… (from: with: after: format:)"
      onSearchTextChange={(text) => setQuery(text.trim())}
      searchBarAccessory={
        <List.Dropdown tooltip="Source Kind" value={source} onChange={setSource}>
          {Object.entries(sources).map(([value, title]) => (
            <List.Dropdown.Item key={value} value={value} title={title} />
          ))}
        </List.Dropdown>
      }
    >
      {result?.matches.length ? (
        <List.Section
          title={result.confident === false ? "Closest matches · Low confidence" : "Matches"}
          subtitle={subtitle}
        >
          {result.matches.map((match) => (
            <MatchRow key={JSON.stringify([match.peer, match.item_id, match.segment_id])} match={match} />
          ))}
        </List.Section>
      ) : (
        <List.EmptyView
          icon={Icon.MagnifyingGlass}
          title={
            error ? "Search unavailable" : loading ? "Searching…" : query ? "No matches" : "Search your Catalog"
          }
          description={
            error ||
            subtitle ||
            (query ? undefined : 'Type a phrase or filter like from:Sarah, after:"last week", or format:docx.')
          }
        />
      )}
    </List>
  );
}
