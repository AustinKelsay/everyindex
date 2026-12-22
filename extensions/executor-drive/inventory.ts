type FileRow = {
  id: string;
  name: string;
  mimeType: string;
  version: string;
  modifiedTime: string;
  size?: string;
  capabilities?: { canDownload?: boolean };
};

type Page = { files: FileRow[]; nextPageToken?: string; incompleteSearch?: boolean };

export async function inventoryPage(
  list: (params: Record<string, string | number | boolean | undefined>) => Promise<Page>,
  pageToken?: string,
) {
  const page = await list({
    q: "trashed = false",
    corpora: "allDrives",
    includeItemsFromAllDrives: true,
    supportsAllDrives: true,
    fields: "nextPageToken,incompleteSearch,files(id,name,mimeType,version,modifiedTime,size,capabilities(canDownload))",
    pageSize: 100,
    pageToken,
  });
  if (page.incompleteSearch || !Array.isArray(page.files)) throw new Error("Incomplete Drive inventory");
  const next = page.nextPageToken;
  if (next !== undefined && (typeof next !== "string" || !next)) throw new Error("Invalid Drive cursor");
  for (const file of page.files) {
    if (!file.id || !file.name || !file.mimeType || !file.version) throw new Error("Incomplete Drive metadata");
  }
  return { files: page.files, nextPageToken: next ?? null };
}

const docx = "application/vnd.openxmlformats-officedocument.wordprocessingml.document";
const xlsx = "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet";
const pptx = "application/vnd.openxmlformats-officedocument.presentationml.presentation";

export function documentFormat(file: Pick<FileRow, "mimeType" | "capabilities">) {
  if (!file.capabilities?.canDownload) return null;
  switch (file.mimeType) {
    case "application/vnd.google-apps.document":
    case "application/vnd.google-apps.presentation":
      return { extension: "txt", exportAs: "text/plain" };
    case "application/vnd.google-apps.spreadsheet":
      return { extension: "xlsx", exportAs: xlsx };
    case "application/pdf": return { extension: "pdf" };
    case docx: return { extension: "docx" };
    case xlsx: return { extension: "xlsx" };
    case pptx: return { extension: "pptx" };
    case "application/vnd.oasis.opendocument.text": return { extension: "odt" };
    case "application/vnd.oasis.opendocument.spreadsheet": return { extension: "ods" };
    case "application/vnd.oasis.opendocument.presentation": return { extension: "odp" };
    case "application/rtf": return { extension: "rtf" };
    case "text/html": return { extension: "html" };
    default:
      return /^(text\/|application\/(json|xml|javascript|x-yaml|yaml|csv|sql|x-sh)$)|\+(json|xml)$/.test(file.mimeType)
        ? { extension: "txt" } : null;
  }
}

// Range requests are for stored bytes only. Google regenerates each native
// export, and even the same version can produce different ZIP bytes.
const partBytes = 192 * 1024;

export async function readPart(
  file: FileRow,
  input: { id: string; version: string; offset: number },
  fetch: (query: string, range?: string) => Promise<Response>,
) {
  const { id, version, offset } = input;
  const format = documentFormat(file);
  if (!format || file.id !== id || file.version !== version || !Number.isSafeInteger(offset) || offset < 0)
    throw new Error("Invalid document or changed version");
  if (format.exportAs && offset !== 0) throw new Error("Cannot resume a native export");
  const result = { id, version, offset };
  if (!format.exportAs && file.size === "0" && !offset) return { ...result, total: 0, data: "" };
  const response = format.exportAs
    ? await fetch("/export?mimeType=" + encodeURIComponent(format.exportAs))
    : await fetch("?alt=media&supportsAllDrives=true", "bytes=" + offset + "-" + (offset + partBytes - 1));
  if (!response.ok) throw new Error("Document read failed: " + response.status);
  const body = new Uint8Array(await response.arrayBuffer());
  const total = format.exportAs ? body.length : Number(file.size);
  const end = format.exportAs ? total : Math.min(offset + partBytes, total);
  if (!Number.isSafeInteger(total) || (offset && offset >= total)) throw new Error("Invalid document range");
  if (response.status === 206) {
    if (format.exportAs || response.headers.get("Content-Range") !== "bytes " + offset + "-" + (end - 1) + "/" + total)
      throw new Error("Unexpected document range");
  } else if (body.length !== total) throw new Error("Incomplete document");
  const bytes = response.status === 206 ? body : body.subarray(offset, end);
  if (bytes.length !== end - offset) throw new Error("Incomplete document range");
  let binary = "";
  for (let i = 0; i < bytes.length; i += 8192) binary += String.fromCharCode(...bytes.subarray(i, i + 8192));
  return { ...result, total, data: btoa(binary) };
}
