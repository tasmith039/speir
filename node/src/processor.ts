import { createServer, type IncomingMessage, type Server } from 'node:http';

/** Which record it is, and the name the processor has in `SPEIR_PROCESSORS`. */
export interface About { id: string; index: string; pipeline: string }

/** Speir sends up to 100 records or 16 MB at a time, and a larger record on its own. */
const MOST = 200 << 20;

/**
 * A processor for Speir: a small web server that turns what was sent into the record to save.
 *
 *     processor((mail: { data: string }) => ({ subject: … })).listen(8080);
 *
 * Start Speir with `SPEIR_PROCESSORS=outlook=http://localhost:8080/` and save with the pipeline `outlook`. If the
 * function throws, that record isn't saved, and whoever sent it gets the message of the error.
 */
export function processor<In extends object = Record<string, any>, Out extends object = Record<string, any>>(process: (record: In, about: About) => Out | Promise<Out>): Server {
  return createServer(async (request, response) => {
    const answer = (status: number, body: object) => {
      const text = JSON.stringify(body);
      response.writeHead(status, { 'content-type': 'application/json', 'content-length': Buffer.byteLength(text), ...(status !== 200 && { connection: 'close' }) }).end(text);
    };
    try {
      if (request.method !== 'POST') { request.resume(); return answer(200, { ok: true }); } // For health checks.
      const { pipeline, docs } = JSON.parse(await read(request));
      answer(200, {
        docs: await Promise.all(docs.map(async (d: { _index: string; _id: string; _source: In }) => {
          try { return { _source: await process(d._source, { id: d._id, index: d._index, pipeline }) }; } catch (e) { return { error: { reason: reason(e) } }; }
        })),
      });
    } catch (e) {
      if (!response.headersSent) answer(400, { error: { reason: reason(e) } });
    }
  });
}

const reason = (e: unknown) => (e instanceof Error ? e.message : String(e));

async function read(request: IncomingMessage): Promise<string> {
  const parts: Buffer[] = [];
  let size = 0;
  for await (const part of request) {
    if ((size += part.length) > MOST) throw new Error('That is more than 200 MB');
    parts.push(part);
  }
  return Buffer.concat(parts).toString();
}

type Headers = Record<string, string>;
export interface LinkOptions {
  /** The largest file to accept, in bytes: 50 MB unless you say. */
  most?: number;
  /** How long to wait for one file, in milliseconds: 30,000 unless you say. */
  timeout?: number;
}
export interface Linked {
  data: Buffer;
  /** What the server says it is, such as `application/pdf`. */
  type: string;
  /** What the server calls the file, or else the last part of the address. */
  name: string;
}

/** Files to fetch at the same time. The rest of a batch waits, so a big import doesn't flood the server they come from. */
const AT_ONCE = 8;

/**
 * Opens links to files, for records that say where a file is instead of containing it.
 *
 *     const open = links({ 'https://files.example.com/mail/': { authorization: `Bearer ${token}` } });
 *     processor(async ({ link }) => ({ link, … (await open(link)).data … }))
 *
 * It opens only what's inside the folders you list, also after a redirect, and sends the headers of a folder only there.
 * Without a list, whoever can save a record could make the processor fetch anything it can reach. Headers can be a
 * function, for a token that has to be renewed.
 */
export function links(folders: Record<string, Headers | (() => Headers | Promise<Headers>)>, { most = 50_000_000, timeout = 30_000 }: LinkOptions = {}): (link: string) => Promise<Linked> {
  const allowed = Object.entries(folders).map(([folder, headers]) => {
    const url = address(folder);
    if (!url || url.search || url.hash) throw new TypeError(`"${folder}" must be a folder that starts with https:// or http://, without a name and password`);
    return { origin: url.origin, path: url.pathname.replace(/\/*$/, '/'), headers };
  });
  let busy = 0;
  const waiting: (() => void)[] = [];

  const open = async (link: string): Promise<Linked> => {
    const signal = AbortSignal.timeout(timeout);
    let url = address(link);
    if (!url) throw new Error(`"${link}" isn't a link that starts with https:// or http://`);
    for (let redirects = 0; ; redirects++) {
      const from = redirects ? `${link} leads to ${url.origin}${url.pathname}, which` : link;
      const folder = allowed.find((f) => f.origin === url!.origin && url!.pathname.startsWith(f.path));
      // Some servers read an encoded slash as a slash, and then ..%2f leaves the folder.
      if (!folder || /%2f|%5c/i.test(url.pathname)) throw new Error(`${from} isn't in a folder this processor may open`);
      const headers = typeof folder.headers === 'function' ? await folder.headers() : folder.headers;
      let response;
      try { response = await fetch(url, { headers, redirect: 'manual', signal }); } catch (e) { throw failed(link, e); }
      const next = response.status >= 300 && response.status < 400 && response.headers.get('location');
      if (next) {
        await response.body?.cancel();
        if (redirects === 5) throw new Error(`${link} redirects more than 5 times`);
        url = address(next, url);
        if (!url) throw new Error(`${link} leads to something that isn't a link`);
        continue;
      }
      if (!response.ok) { await response.body?.cancel(); throw new Error(`${link} answered with status ${response.status}`); }
      const parts: Uint8Array[] = [];
      let size = 0;
      try {
        for await (const part of response.body ?? []) {
          if ((size += part.length) > most) throw new RangeError(`${link} is more than ${most / 1_000_000} MB`);
          parts.push(part);
        }
      } catch (e) { throw e instanceof RangeError ? e : failed(link, e); }
      return { data: Buffer.concat(parts), type: (response.headers.get('content-type') ?? '').split(';')[0]!.trim().toLowerCase(), name: called(response.headers.get('content-disposition') ?? '', url) };
    }
  };

  return async (link) => {
    if (busy < AT_ONCE) busy++;
    else await new Promise<void>((go) => waiting.push(go));
    try { return await open(link); } finally {
      const next = waiting.shift();
      if (next) next(); else busy--;
    }
  };
}

/** A web address without a name and password in it, or nothing. */
function address(text: unknown, from?: URL): URL | undefined {
  const url = typeof text === 'string' && URL.canParse(text, from) ? new URL(text, from) : undefined;
  return url && /^https?:$/.test(url.protocol) && !url.username && !url.password ? url : undefined;
}

/** `attachment; filename="plan.pdf"; filename*=UTF-8''pl%C3%A5n.pdf`: the second one is for names that aren't plain English. */
function called(disposition: string, url: URL): string {
  const plain = /(?:^|[;\s])filename\s*=\s*(?:"((?:[^"\\]|\\.)*)"|([^";\s]+))/i.exec(disposition);
  const encoded = /(?:^|[;\s])filename\*\s*=\s*utf-8'[^']*'([^;\s]+)/i.exec(disposition)?.[1] ?? (plain ? undefined : url.pathname);
  let name = plain?.[1]?.replace(/\\(.)/g, '$1') ?? plain?.[2] ?? '';
  if (encoded) try { name = decodeURIComponent(encoded); } catch { name ||= encoded; }
  return name.replace(/^.*[/\\]/s, '');
}

const failed = (link: string, e: any) => new Error(`Can't open ${link}: ${e.name === 'TimeoutError' ? 'it took too long' : e.cause?.message || e.message}`);
