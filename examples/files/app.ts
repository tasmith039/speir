// A small web app: drop files on it, search them, and look at them. Everything it does with Speir is in here.
//
//     node app.ts                  then open http://localhost:3000
//     node app.ts ~/Documents      first saves every file in a folder
//     node app.ts links.txt        first saves the files behind these links, one on each line
//     READ_ONLY=1 node app.ts …    after that, nobody can add or remove anything
import { createHash, randomBytes } from 'node:crypto';
import { constants, createReadStream, createWriteStream } from 'node:fs';
import { copyFile, mkdir, readdir, readFile, rename, rm, stat, writeFile } from 'node:fs/promises';
import { createServer, type IncomingMessage, type ServerResponse } from 'node:http';
import { join, relative } from 'node:path';
import { Transform } from 'node:stream';
import { pipeline } from 'node:stream/promises';
import { promisify } from 'node:util';
import { gzip } from 'node:zlib';
import { BulkError, Speir, SpeirError } from '../../node/src/index.ts'; // In your own app: from '@sneakykiwi/speir'
import { links } from '../../node/src/processor.ts';
import { TABS } from './grid.ts';
import { typeOf } from './kinds.ts';
import type { Upload } from './processor.ts';
import type { Preview } from './read.ts';
import { FIELDS, INDEX, type Saved } from './record.ts';
import { escape } from './safe.ts';
import { readTable } from './text.ts';

const { SPEIR_URL, SPEIR_PASSWORD, SPEIR_KEY, PROCESSOR = 'http://localhost:8080/', ORIGINALS = join(import.meta.dirname, 'originals'), LINKS = '{}', PORT = '3000', HOST = '127.0.0.1', READ_ONLY, DEMO_PASSWORDS } = process.env;

/** Only for a demo: a JSON file with the names of files and their passwords, which the page tells everybody. */
const passwords = new Map<string, string>(DEMO_PASSWORDS ? Object.entries(JSON.parse(await readFile(DEMO_PASSWORDS, 'utf8'))) : []);

// Reading a batch of files can take minutes.
const speir = new Speir(SPEIR_URL, { ...(SPEIR_KEY ? { apiKey: SPEIR_KEY } : { password: SPEIR_PASSWORD }), timeout: 600_000 });

// What goes in is a file or a link to one, and the processor makes a page of it.
const files = speir.index<Saved, Upload>(INDEX, FIELDS, { pipeline: 'files' });

/**
 * The files somebody may see. Everything below asks for a file here before it shows any of it. When your app has a
 * login, return an index that was opened with that person's own key, and the other files don't exist for them.
 */
const filesFor = (_request: IncomingMessage) => files;

/** Larger files are found by their name only. Speir takes 100 MB at a time, and base64 adds a third. */
const READ = 50_000_000;
/** The browser shows these itself, and there are no words in them. */
const readable = (file: string, size: number) => size <= READ && (typeOf(file) === undefined || typeOf(file) === 'application/pdf');

/** The id comes from the file or the link, so the same one twice is still one, and saving a link again updates it. */
const idOf = (link: string) => createHash('sha256').update(link).digest('hex').slice(0, 32);
const isId = (id: string) => /^[0-9a-f]{32}$/.test(id);
const original = (id: string) => join(ORIGINALS, id);
const open = links(JSON.parse(LINKS));

/** Keeps the file, and returns what to send. */
async function keep(file: string, date: Date, from: AsyncIterable<Uint8Array>, copy?: string): Promise<{ id: string; upload: Upload }> {
  const hash = createHash('sha256');
  let size = 0;
  const part = original(`.${randomBytes(8).toString('hex')}`);
  const measure = new Transform({ transform(chunk, _encoding, done) { hash.update(chunk); size += chunk.length; done(null, chunk); } });
  try {
    if (copy) {
      for await (const chunk of from) { hash.update(chunk); size += chunk.length; }
      await copyFile(copy, part, constants.COPYFILE_FICLONE); // Where the disk can do it, the copy takes no room.
    } else await pipeline(from, measure, createWriteStream(part));
    const id = hash.digest('hex').slice(0, 32);
    await rename(part, original(id));
    return { id, upload: { file, size, date: date.toISOString(), ...(readable(file, size) && { data: await readFile(original(id), 'base64') }) } };
  } finally { await rm(part, { force: true }); }
}

/** The files in a folder, or the links in a text file. Hidden files and folders are left out. */
async function* everythingIn(from: string): AsyncGenerator<{ id: string; upload: Upload }> {
  if ((await stat(from)).isFile()) {
    for (const link of (await readFile(from, 'utf8')).split('\n').map((l) => l.trim())) if (link) yield { id: idOf(link), upload: { link } };
    return;
  }
  for (const f of await readdir(from, { recursive: true, withFileTypes: true })) {
    const path = join(f.parentPath, f.name);
    if (!f.isFile() || relative(from, path).split(/[/\\]/).some((p) => p.startsWith('.'))) continue;
    yield keep(f.name, (await stat(path)).mtime, createReadStream(path), path);
  }
}

/**
 * The page of one file, for the frame. The browser runs nothing in it and loads nothing for it: pictures from the
 * internet would tell whoever made the file that it was read, so those wait until someone asks for them.
 */
function show(response: ServerResponse, record: Pick<Saved, 'html' | 'text' | 'kind'>, pictures: boolean) {
  response.writeHead(200, {
    'content-type': 'text/html; charset=utf-8',
    'content-security-policy': `sandbox allow-popups allow-popups-to-escape-sandbox; default-src 'none'; style-src 'unsafe-inline'; img-src data:${pictures ? ' https: http:' : ''}`,
    'referrer-policy': 'no-referrer',
  });
  const text = record.text.slice(0, 1_000_000);
  response.end(`<!doctype html><meta charset="utf-8"><style>${STYLE}</style><body class="${record.kind}"><main>${record.html ?? `<pre>${escape(text)}</pre>${text.length < record.text.length ? '<p>There is more of it, which is searched but not shown here.</p>' : ''}`}</main>`);
}
const STYLE = `body { font: 15px/1.5 system-ui, sans-serif; color: #1a1a1a; background: #fff; margin: 16px; overflow-wrap: anywhere } img { max-width: 100%; height: auto }
pre { font: inherit; white-space: pre-wrap } .text pre, pre code { font: 13px/1.5 ui-monospace, Menlo, Consolas, monospace }
.document, .slides { background: #f3f3f3 } .document main, .slides section { max-width: 820px; margin: 0 auto 16px; padding: 32px 40px; background: #fff; box-shadow: 0 1px 4px #0003 } main > :first-child { margin-top: 0 }
.document table, .slides table { border-collapse: collapse } .document td, .document th, .slides td, .slides th { border: 1px solid #ccc; padding: 4px 8px; vertical-align: top } td > p { margin: 0 } main > header, main > footer { color: #666; font-size: 13px; white-space: pre-line; margin: 0 0 20px } main > footer { margin: 20px 0 0 }
.slides section { min-height: 380px } .slides section p span, .slides section li span { font-size: 18px !important } .slides section h1 span { font-size: 28px !important } .slide-note { max-width: 820px; margin: -8px auto 24px; color: #555 } .slide-note::before { content: "Notes"; font-weight: 600 }
.sheet { margin: 0; font-size: 13px } .grid { border-collapse: collapse } .grid td, .grid th { border: 1px solid #ddd; padding: 3px 8px; vertical-align: top; max-width: 420px } .grid .n { text-align: right; white-space: nowrap } .grid .b { font-weight: 600 } .grid .c { background: linear-gradient(225deg, #d33 5px, #fff0 0) }
.grid th { background: #f3f3f3; color: #666; font-weight: 400; position: sticky; left: 0 } .grid tr:first-child th { top: 0; z-index: 1 } .tabs + .sheet, .tabs ~ .sheet { display: none } section.sheet:target, body:not(:has(section:target)) .tabs + .sheet { display: block !important }
section.sheet p { margin: 16px } .tabs { position: fixed; bottom: 0; left: 0; right: 0; z-index: 2; display: flex; overflow: auto; background: #f3f3f3; border-top: 1px solid #ccc } .tabs a { padding: 8px 16px; color: #444; text-decoration: none; white-space: nowrap; border-right: 1px solid #ccc } .tabs ~ .sheet { padding-bottom: 44px }
${Array.from({ length: TABS }, (_, i) => `body:has(#sheet${i + 1}:target) .tabs a:nth-child(${i + 1})`).join(', ')}, body:not(:has(section:target)) .tabs a:first-child { background: #fff; color: #000; font-weight: 600 }
.picture { text-align: center } .card { max-width: 640px; margin: 0 auto 16px; padding: 20px 24px; border: 1px solid #ddd; border-radius: 10px } .card h2 { margin: 0 0 12px; font-size: 19px } .card img { float: right; max-width: 96px; border-radius: 8px } dl { display: grid; grid-template-columns: max-content 1fr; gap: 6px 16px; margin: 0 } dt { color: #666 } dd { margin: 0 }`;

/** The file itself. The browser shows only what it can show safely, and saves everything else. */
async function send(request: IncomingMessage, response: ServerResponse, id: string, record: Saved, save: boolean) {
  if (record.made) throw new Problem('There is no file behind this record');
  const type = save ? undefined : typeOf(record.file);
  const headers: Record<string, string> = {
    'content-type': type ?? 'application/octet-stream',
    'content-disposition': `${type ? 'inline' : 'attachment'}; filename*=UTF-8''${encodeURIComponent(record.file).replace(/['()*]/g, (c) => `%${c.charCodeAt(0).toString(16)}`)}`,
    'x-content-type-options': 'nosniff',
    'cache-control': 'private, no-cache',
    // An SVG picture can contain scripts, and they'd run if somebody opens it in a tab. Chrome's PDF viewer doesn't work in a sandbox, and has its own.
    ...(type !== 'application/pdf' && { 'content-security-policy': 'sandbox; default-src \'none\'; style-src \'unsafe-inline\'; img-src data:' }),
  };
  if (record.link) {
    const { data } = await open(record.link);
    return void response.writeHead(200, { ...headers, 'content-length': data.length }).end(data);
  }
  const { size } = await stat(original(id));
  // Players ask for the part they need.
  const [, from, to] = /^bytes=(\d*)-(\d*)$/.exec(request.headers.range ?? '') ?? [];
  const start = from ? Number(from) : to ? Math.max(0, size - Number(to)) : 0;
  const end = from && to ? Math.min(Number(to), size - 1) : size - 1;
  const partly = !!(from || to);
  if (partly && start > end) return void response.writeHead(416, { 'content-range': `bytes */${size}` }).end();
  response.writeHead(partly ? 206 : 200, { ...headers, 'accept-ranges': 'bytes', 'content-length': end - start + 1, ...(partly && { 'content-range': `bytes ${start}-${end}/${size}` }) });
  await pipeline(createReadStream(original(id), { start, end: Math.max(end, 0) }), response).catch(() => {}); // Closing the page halfway is fine.
}

/** Asks the processor, which is the only one that talks to LibreOffice. */
async function ask(pipeline: 'pdf' | 'look' | 'unlock', record: Upload & { sheet?: number; password?: string }): Promise<Partial<Preview> & { ready?: boolean; pdf?: string; look?: string; problem?: string }> {
  const answer = await fetch(PROCESSOR, { method: 'POST', body: JSON.stringify({ pipeline, docs: [{ _source: record }] }), signal: AbortSignal.timeout(300_000) });
  const { docs, error } = await answer.json() as any;
  if (error || docs[0].error) throw new Problem((error ?? docs[0].error).reason);
  return docs[0]._source;
}
class Problem extends Error {}

/** As it looks on paper. Each file is converted once. */
async function exact(response: ServerResponse, id: string, record: Saved) {
  if (!record.exact || record.made) throw new Problem('There is no such view of this file');
  const kept = `${original(id)}.pdf`;
  let pdf = record.link ? undefined : await readFile(kept).catch(() => undefined);
  if (!pdf) {
    const data = record.link ? (await open(record.link)).data : await readFile(original(id));
    pdf = Buffer.from((await ask('pdf', { file: record.file, data: data.toString('base64') })).pdf!, 'base64');
    if (!record.link) await writeFile(kept, pdf);
  }
  response.writeHead(200, { 'content-type': 'application/pdf', 'content-length': pdf.length, 'x-content-type-options': 'nosniff', 'cache-control': 'private, no-cache' }).end(pdf);
}

/** Pages of files with a password, for the frame that shows them. Each can be opened once, within a minute, and is only here in memory. */
const unlocked = new Map<string, { id: string } & Pick<Saved, 'html' | 'text' | 'kind'>>();

/** What's in a file with a password, for whoever knows that. Neither of them is saved anywhere, or written in the log. */
async function unlock(request: IncomingMessage, id: string, record: Saved) {
  if (!record.locked) throw new Problem('It has no password');
  let password = '';
  for await (const part of request.setEncoding('utf8')) if ((password += part).length > 1000) throw new Problem('That isn\'t the password');
  const data = record.link ? (await open(record.link)).data : await readFile(original(id));
  const { problem, html, text = '', kind = record.kind, pdf, macros } = await ask('unlock', { file: record.file, data: data.toString('base64'), password });
  if (problem) throw new Problem(problem);
  if (pdf) return { macros, pdf };
  const key = randomBytes(16).toString('hex');
  unlocked.set(key, { id, html, text, kind });
  if (unlocked.size > 20) unlocked.delete(unlocked.keys().next().value!); // The oldest.
  setTimeout(() => unlocked.delete(key), 60_000).unref();
  return { macros, page: `/files/${id}/unlocked/${key}` };
}

/** A sheet of a drawing, or the triangles of a 3D file. Those are made once too, and kept small. */
async function look(response: ServerResponse, id: string, record: Saved, sheet: number) {
  if (record.show !== 'model' && !(record.show === 'drawing' && record.sheets?.[sheet])) throw new Problem('There is no such view of this file');
  if (record.show === 'model') sheet = 0; // There is only one view of it, so it's kept only once.
  const kept = `${original(id)}.look${sheet}`;
  let packed = record.link ? undefined : await readFile(kept).catch(() => undefined);
  if (!packed) {
    const data = record.link ? (await open(record.link)).data : await readFile(original(id));
    packed = await promisify(gzip)(Buffer.from((await ask('look', { file: record.file, data: data.toString('base64'), sheet })).look!, 'base64'), { level: 4 });
    if (!record.link) await writeFile(kept, packed);
  }
  response.writeHead(200, {
    'content-type': record.show === 'drawing' ? 'image/svg+xml' : 'application/octet-stream', 'content-encoding': 'gzip', 'content-length': packed.length,
    'content-security-policy': 'sandbox; default-src \'none\'; style-src \'unsafe-inline\'', 'x-content-type-options': 'nosniff', 'cache-control': 'private, no-cache',
  }).end(packed);
}

/** What the page needs to show drawings and 3D files, and to explain search. It only asks for them when somebody looks. */
const SCRIPTS: Record<string, string> = {
  '/viewer.js': 'viewer.js', '/explain.js': 'explain.js', '/three.module.js': 'node_modules/three/build/three.module.js', '/three.core.js': 'node_modules/three/build/three.core.js',
  '/OrbitControls.js': 'node_modules/three/examples/jsm/controls/OrbitControls.js',
};

let office: { ready: Promise<boolean>; until: number } | undefined;
const officeReady = () => {
  if (!office || office.until < Date.now()) office = { ready: ask('pdf', {}).then((a) => !!a.ready, () => false), until: Date.now() + 10_000 };
  return office.ready;
};

async function answer(request: IncomingMessage, response: ServerResponse) {
  const url = new URL(request.url!, 'http://localhost');
  const json = (status: number, body: object) => void response.writeHead(status, { 'content-type': 'application/json' }).end(JSON.stringify(body));
  const [, part, id = '', view = '', key = ''] = url.pathname.split('/');
  const files = filesFor(request);

  if (request.method === 'GET' && url.pathname === '/') {
    response.writeHead(200, { 'content-type': 'text/html; charset=utf-8' }).end(await readFile(join(import.meta.dirname, 'page.html')));
  } else if (request.method === 'GET' && SCRIPTS[url.pathname]) {
    response.writeHead(200, { 'content-type': 'text/javascript; charset=utf-8', 'content-encoding': 'gzip', 'cache-control': 'max-age=3600' }).end(await promisify(gzip)(await readFile(join(import.meta.dirname, SCRIPTS[url.pathname]!))));
  } else if (request.method === 'POST' && part === 'files' && isId(id) && view === 'unlock') {
    if (!fromHere(request)) return json(403, { error: 'Not from here' });
    const record = await files.get(id);
    if (!record) throw new Problem('There is no such file');
    response.setHeader('cache-control', 'no-store');
    json(200, await unlock(request, id, record));
  } else if (READ_ONLY && !['GET', 'HEAD'].includes(request.method!)) {
    json(403, { error: 'Files can\'t be added or removed here' });
  } else if (request.method === 'GET' && url.pathname === '/search') {
    const text = url.searchParams.get('q')?.trim();
    const ending = url.searchParams.getAll('type'); // Such as msg.
    const real = url.searchParams.has('real'); // Without the records of demo-records.ts.
    const [page, exact] = await Promise.all([files.search({
      ...(text ? { text, fields: ['title^3', 'name^3', 'file^3', 'from.name^2', 'from.email', 'to.name', 'attachments.name', 'text'], asYouType: true } : { sort: '-date' }),
      where: { ...(ending.length && { ending }), ...(real && { made: { not: true } }) },
      counts: { ending: 50, made: 1 },
      select: ['file', 'kind', 'ending', 'title', 'show', 'exact', 'note', 'facts', 'sheets', 'size', 'date', 'from', 'to', 'attachments', 'link', 'locked', 'macros', 'made'], // Not the HTML and the text of every result.
      size: 100,
    }), officeReady()]);
    const made = page.counts.made[0]?.count ?? 0; // Also when they're left out: a filter doesn't change the counts of its own field.
    json(200, {
      total: page.total, took: page.took, types: page.counts.ending, ...((made || real) && { real: real ? page.total : page.total - made }), exact, readOnly: !!READ_ONLY,
      hits: page.hits.map((h) => (h.record.locked && passwords.has(h.record.file) ? { ...h, password: passwords.get(h.record.file) } : h)),
    });
  } else if (part === 'files' && isId(id) && ['GET', 'HEAD', 'DELETE'].includes(request.method!)) {
    if (request.method === 'DELETE' && !fromHere(request)) return json(403, { error: 'Not from here' });
    const record = await files.get(id);
    if (!record) throw new Problem('There is no such file');
    if (request.method === 'DELETE') {
      await files.delete(id, { refresh: true });
      await Promise.all(['', '.pdf', ...(record.sheets ?? ['']).map((_, i) => `.look${i}`)].map((end) => original(id) + end).map((f) => rm(f, { force: true })));
      return json(200, { id });
    }
    if (view === 'unlocked') {
      const page = unlocked.get(key);
      if (page?.id !== id) throw new Problem('Type the password again to see it');
      unlocked.delete(key);
      response.setHeader('cache-control', 'no-store');
      show(response, page, false);
    } else if (view === 'page') show(response, record.made && record.kind === 'sheet' ? { ...record, ...readTable(record.text) } : record, url.searchParams.has('pictures'));
    else if (view === 'exact') await exact(response, id, record);
    else if (view === 'look') await look(response, id, record, Number(url.searchParams.get('sheet')) || 0);
    else if (view === 'original') await send(request, response, id, record, url.searchParams.has('save'));
    else throw new Problem('There is no such view');
  } else if (request.method === 'POST' && url.pathname === '/files') {
    if (!fromHere(request)) return json(403, { error: 'Not from here' });
    const link = url.searchParams.get('link');
    const name = (url.searchParams.get('name') ?? '').replace(/^.*[/\\]/s, '').slice(-200) || 'unnamed';
    const saved = link ? { id: idOf(link), upload: { link } } : await keep(name, new Date(Number(url.searchParams.get('date')) || Date.now()), request);
    try { await files.put(saved.id, saved.upload, { refresh: true }); } catch (e) {
      if (!link && !(await files.has(saved.id).catch(() => true))) await rm(original(saved.id), { force: true });
      throw e;
    }
    json(201, { id: saved.id });
  } else json(404, { error: 'There is nothing here' });
}

/** Another website open in the same browser could send things here too. */
const fromHere = (request: IncomingMessage) => ['same-origin', undefined].includes(request.headers['sec-fetch-site'] as string | undefined);

await mkdir(ORIGINALS, { recursive: true });
await speir.ready();
if (process.argv[2]) {
  const started = Date.now();
  const ids = new WeakMap<Upload, string>();
  const everything = async function* () { for await (const { id, upload } of everythingIn(process.argv[2]!)) { ids.set(upload, id); yield upload; } };
  // Few at a time, because LibreOffice needs seconds for each old Office file.
  const saved = await files.putMany(everything(), { id: (u) => ids.get(u)!, batch: 20, refresh: true }).catch((e) => {
    if (!(e instanceof BulkError)) throw e;
    for (const { record, error } of e.failed as { record: Upload; error: Error }[]) console.log(`Not saved: ${record.link ?? record.file}: ${error instanceof SpeirError ? error.reason : error.message}`);
    return e.saved;
  });
  console.log(`Saved ${saved} files in ${((Date.now() - started) / 1000).toFixed(1)} seconds`);
}
createServer((request, response) => {
  answer(request, response).catch((e) => {
    const known = e instanceof Problem || (e instanceof SpeirError && e.status < 500) || /isn't in a folder|Can't open|answered with status/.test(e.message);
    if (!known) console.error(e);
    if (response.headersSent) return void response.destroy();
    const error = !known ? 'Something went wrong. The log has the details' : e instanceof SpeirError ? e.reason : e.message;
    // Views are shown in a frame, where people read them.
    if (request.method === 'GET' && request.url!.startsWith('/files/')) response.writeHead(known ? 404 : 500, { 'content-type': 'text/plain; charset=utf-8' }).end(error);
    else response.writeHead(known ? 400 : 500, { 'content-type': 'application/json' }).end(JSON.stringify({ error }));
  });
}).listen(Number(PORT), HOST, () => console.log(`Open http://localhost:${PORT}`));
