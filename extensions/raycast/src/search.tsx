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
import { request } from "./requests.ts";
import { detailMarkdown, literal, segmentTime, type Match, type SearchResult } from "./results.ts";

const icons = {
  text: Icon.TextDocument,
  pdf: Icon.Document,
  image: Icon.Image,
  video: Icon.FilmStrip,
  audio: Icon.Waveform,
};

function MatchActions({ match, inspect = false }: { match: Match; inspect?: boolean }) {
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

  return (
    <ActionPanel>
      {inspect && <Action.Push title="Inspect" icon={Icon.Eye} target={<Peek match={match} />} />}
      <Action.CopyToClipboard
        title="Copy Locator"
        content={match.locator}
        shortcut={{ modifiers: ["cmd"], key: "c" }}
      />
      {path && <Action title="Reveal in Finder" icon={Icon.Finder} onAction={() => perform(showInFinder)} />}
      {path && <Action title="Open" icon={Icon.ArrowNe} onAction={() => perform(open)} />}
    </ActionPanel>
  );
}

function Peek({ match }: { match: Match }) {
  const [markdown, setMarkdown] = useState<string>();
  useEffect(() => {
    const prefs = getPreferenceValues<Preferences>();
    return request(
      async (signal) => detailMarkdown(await peek(prefs, match, signal)),
      setMarkdown,
      (error) => setMarkdown(`# Peek unavailable\n\n${literal(error)}`),
    );
  }, [match]);
  return (
    <Detail
      navigationTitle={match.peer ?? match.source_name}
      isLoading={!markdown}
      markdown={markdown}
      actions={<MatchActions match={match} />}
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

  const warnings = result?.peer_warnings.map((w) => `${w.peer}: ${w.message}`).join(" · ");
  const loading = !!query && !result && !error;
  return (
    <List
      filtering={false}
      isLoading={loading}
      searchBarPlaceholder="Search Everyindex…"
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
          subtitle={warnings}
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
          description={error || warnings || (query ? undefined : "Type a phrase or a name to start.")}
        />
      )}
    </List>
  );
}
