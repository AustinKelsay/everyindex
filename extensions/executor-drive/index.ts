import { decodeJson, defineApp, defineProvider, number, object, oauth2, query, router, string } from "apps";
import { addresses, google, single } from "./tools/shared.js";
import { drive as driveTools } from "./tools/drive.js";
import { documentFormat, inventoryPage, readPart } from "./inventory.js";

const base = "https://www.googleapis.com/drive/v3";
const about = object({ user: object({ permissionId: string(), displayName: string() }) });
const drive = defineProvider({
  name: "Google Drive",
  hosts: ["www.googleapis.com"],
  auth: {
    oauth: oauth2({
      discover: "https://accounts.google.com",
      scopes: ["https://www.googleapis.com/auth/drive.readonly"],
      authorizationParams: { access_type: "offline", prompt: "consent" },
    }),
  },
  async health({ account, fetch, signal }) {
    const response = await fetch(base + "/about?fields=user(permissionId,displayName)", {
      signal, headers: { Authorization: "Bearer " + account.fields.access_token },
    });
    const { user } = await decodeJson(response, about);
    return { accountInfo: { externalId: user.permissionId, displayName: user.displayName } };
  },
});

export default defineApp(
  { user: { accounts: { drive: drive.many() } } },
  async ({ user }) => {
    const source = { accounts: user?.accounts.drive ?? [], address: addresses.drive, api: () => "api" };
    const { search, read } = driveTools(source).tools;
    const inventory = query(
      {
        description: "List a page of non-trashed Drive files for one linked account.",
        input: object({ account: string({ minLength: 1 }), pageToken: string().optional() }),
      },
      async (ctx, input) => {
        const target = await single(ctx, source, input.account);
        const page = await inventoryPage((params) => google(ctx, target, base + "/files", { search: params }), input.pageToken);
        return {
          nextPageToken: page.nextPageToken,
          files: page.files.map(file => ({
            ...file, document: documentFormat(file)?.extension ?? null,
          })),
        };
      },
    );
    const document = query(
      {
        description: "Read a chunk of one downloadable document at the listed version.",
        input: object({ account: string({ minLength: 1 }), id: string(), version: string(), offset: number() }),
      },
      async (ctx, input) => {
        if (!/^[A-Za-z0-9_-]+$/.test(input.id)) throw new Error("Invalid file ID");
        const target = await single(ctx, source, input.account);
        const url = base + "/files/" + input.id;
        const file = await google(ctx, target, url, {
          search: { fields: "id,mimeType,version,size,trashed,capabilities(canDownload)", supportsAllDrives: true },
        });
        if (file.trashed) throw new Error("File no longer in Drive");
        return readPart(file, input, (suffix, range) => ctx.fetch(url + suffix, {
          signal: ctx.signal,
          headers: { Authorization: "Bearer " + target.account.fields.access_token, ...(range ? { Range: range } : {}) },
        }));
      },
    );
    return { tools: router({ search, read, inventory, document }, {
      title: "Drive Read Only", description: "List, search and read files in Google Drive.",
    }) };
  },
);
