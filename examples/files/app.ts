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
import { changed, chosenIn, KINDS, searchWithFacets } from './facets.ts';
import { keyFor, Keys, type Person, readPeople } from './people.ts';
import { isProject, type Known, named, type Project, projectsLike, saveProjects } from './projects.ts';
import { FIELDS, INDEX, type Saved } from './record.ts';
import { escape } from './safe.ts';
import { checked, DEFAULTS, Saved as SavedSettings, Wrong } from './settings.ts';
import { readTable } from './text.ts';
import { Unlocked } from './unlocked.ts';

const { SPEIR_URL, SPEIR_PASSWORD, SPEIR_KEY, PROCESSOR = 'http://localhost:8080/', ORIGINALS = join(import.meta.dirname, 'originals'), LINKS = '{}', PORT = '3000', HOST = '127.0.0.1', READ_ONLY, DEMO_PASSWORDS, VIEW_AS, UNLOCKED_MINUTES = '5', SETTINGS_PASSWORD } = process.env;

/** Only for a demo: a JSON file with the names of files and their passwords, which the page tells everybody. */
const passwords = new Map<string, string>(DEMO_PASSWORDS ? Object.entries(JSON.parse(await readFile(DEMO_PASSWORDS, 'utf8'))) : []);

/** Only for a demo too: a JSON file with people, whom everybody can pick to see the files as they do. */
const people = VIEW_AS ? await readPeople(VIEW_AS) : new Map<string, Person>();
if (people.size && (!SPEIR_PASSWORD || SPEIR_KEY)) throw new Error('VIEW_AS needs SPEIR_PASSWORD, here and for Speir, and no SPEIR_KEY: only the password can make keys for people');

// Reading a batch of files can take minutes.
const speir = new Speir(SPEIR_URL, { ...(SPEIR_KEY ? { apiKey: SPEIR_KEY } : { password: SPEIR_PASSWORD }), timeout: 600_000 });

/**
 * What somebody sees the files with. Everything below asks here before it shows any of a file. When your app has a login,
 * return a Speir that was opened with that person's own key, and the other files don't exist for them. With `VIEW_AS`,
 * that's who the address says. In your app, it's who the token of the request is for, after you checked that.
 */
async function speirFor(_request: IncomingMessage, as: string | undefined): Promise<Speir> {
  if (as === undefined) return speir;
  const person = people.get(as);
  if (!person) throw new Problem('There is no such person');
  return keys.for(person.projects);
}
const keys = new Keys(speir, SPEIR_URL);
// What goes in is a file or a link to one, and the processor makes a page of it.
const filesOf = (speir: Speir) => speir.index<Saved, Upload>(INDEX, FIELDS, { pipeline: 'files' });

const settings = new SavedSettings(speir, SETTINGS_PASSWORD);

/** Larger files are found by their name only. Speir takes 100 MB at a time, and base64 adds a third. */
const READ = 50_000_000;
/** The browser shows these itself, and there are no words in them. */
const readable = (file: string, size: number) => size <= READ && (typeOf(file) === undefined || typeOf(file) === 'application/pdf');

/** The id comes from the file or the link, so the same one twice is still one, and saving a link again updates it. */
const idOf = (link: string) => createHash('sha256').update(link).digest('hex').slice(0, 32);
const isId = (id: string) => /^[0-9a-f]{32}$/.test(id);
const original = (id: string) => join(ORIGINALS, id);
const open = links(JSON.parse(LINKS));

/** Keeps the file, and returns what to send. The same file in two projects is two files, so that each can lose its own. */
async function keep(file: string, date: Date, from: AsyncIterable<Uint8Array>, copy?: string, project?: string): Promise<{ id: string; upload: Upload }> {
  const hash = createHash('sha256');
  let size = 0;
  const part = original(`.${randomBytes(8).toString('hex')}`);
  const measure = new Transform({ transform(chunk, _encoding, done) { hash.update(chunk); size += chunk.length; done(null, chunk); } });
  try {
    if (copy) {
      for await (const chunk of from) { hash.update(chunk); size += chunk.length; }
      await copyFile(copy, part, constants.COPYFILE_FICLONE); // Where the disk can do it, the copy takes no room.
    } else await pipeline(from, measure, createWriteStream(part));
    const content = hash.digest('hex').slice(0, 32);
    const id = project ? idOf(`${project}/${content}`) : content;
    await rename(part, original(id));
    return { id, upload: { file, size, date: date.toISOString(), ...(project && { project }), ...(readable(file, size) && { data: await readFile(original(id), 'base64') }) } };
  } finally { await rm(part, { force: true }); }
}

/**
 * The files in a folder, or the links in a text file. Hidden files and folders are left out, except for `.projects.json`:
 * that has the projects, as `{"P-1002": {"name": "…"}}`, and what's in the folder `P-1002` belongs to that one.
 */
async function* everythingIn(from: string): AsyncGenerator<{ id: string; upload: Upload }> {
  if ((await stat(from)).isFile()) {
    for (const link of (await readFile(from, 'utf8')).split('\n').map((l) => l.trim())) if (link) yield { id: idOf(link), upload: { link } };
    return;
  }
  const projects: Record<string, Project> = JSON.parse(await readFile(join(from, '.projects.json'), 'utf8').catch((e) => { if (e.code !== 'ENOENT') throw e; return '{}'; }));
  const wrong = Object.keys(projects).find((id) => !isProject(id));
  if (wrong !== undefined) throw new Error(`"${wrong}" can't be the id of a project. It takes letters, numbers, dots and dashes`);
  if (Object.keys(projects).length) await saveProjects(speir, Object.entries(projects).map(([id, project]): Known => ({ id, ...project })));
  for (const f of await readdir(from, { recursive: true, withFileTypes: true })) {
    const path = join(f.parentPath, f.name);
    const folders = relative(from, path).split(/[/\\]/);
    if (!f.isFile() || folders.some((p) => p.startsWith('.'))) continue;
    yield keep(f.name, (await stat(path)).mtime, createReadStream(path), path, folders.length > 1 && Object.hasOwn(projects, folders[0]!) ? folders[0] : undefined);
  }
}

/**
 * The page of one file, for the frame. The browser runs nothing in it and loads nothing for it: pictures from the
 * internet would tell whoever made the file that it was read, so those wait until someone asks for them.
 */
const framed = (pictures = false) => ({
  'content-type': 'text/html; charset=utf-8',
  'content-security-policy': `sandbox allow-popups allow-popups-to-escape-sandbox; default-src 'none'; style-src 'unsafe-inline'; img-src data:${pictures ? ' https: http:' : ''}`,
  'referrer-policy': 'no-referrer',
});
/** Cloudflare replaces email addresses in web pages with "[email protected]", and needs a script to show them again. The comments around it all tell it not to. */
function pageOf(record: Pick<Saved, 'html' | 'text' | 'kind'>): string {
  const text = record.text.slice(0, 1_000_000);
  return `<!doctype html><meta charset="utf-8"><style>${STYLE}</style><body class="${record.kind}"><!--email_off--><main>${record.html ?? `<pre>${escape(text)}</pre>${text.length < record.text.length ? '<p>There is more of it, which is searched but not shown here.</p>' : ''}`}</main><!--/email_off-->`;
}
const STYLE = `body { font: 15px/1.5 system-ui, sans-serif; color: #1a1a1a; background: #fff; margin: 16px; overflow-wrap: anywhere } img { max-width: 100%; height: auto }
/* Arabic and Hebrew start on the right, unless the file says itself where its text starts. */
:is(pre, p, h1, h2, h3, h4, h5, h6, li, td, dd):not([dir], [dir] *, [style*="direction"], [style*="direction"] *) { unicode-bidi: plaintext }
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
/** Where a part of the list ended, as `next` said it: two values, from an address that anybody can change. */
function afterOf(value: string | null): unknown[] | undefined {
  if (value === null) return undefined;
  let after: unknown;
  try { after = JSON.parse(value); } catch { /* It's said below. */ }
  if (!Array.isArray(after) || after.length !== 2 || !after.every((v) => v === null || ['number', 'string'].includes(typeof v))) throw new Problem('That isn\'t a place in the list');
  return after;
}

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

const unlocked = new Unlocked(Number(UNLOCKED_MINUTES));

/** What's in a file with a password, for whoever knows that. Neither of them is saved on disk or in Speir, or written in the log. */
async function unlock(request: IncomingMessage, id: string, record: Saved) {
  if (!record.locked) throw new Problem('It has no password');
  const password = await textOf(request, 1000);
  if (password === undefined) throw new Problem('That isn\'t the password');
  const data = record.link ? (await open(record.link)).data : await readFile(original(id));
  const { problem, html, text = '', kind = record.kind, pdf, macros } = await ask('unlock', { file: record.file, data: data.toString('base64'), password });
  if (problem) throw new Problem(problem);
  const key = unlocked.add(pdf ? { id, type: 'application/pdf', data: Buffer.from(pdf, 'base64') } : { id, type: 'text/html; charset=utf-8', data: Buffer.from(pageOf({ html, text, kind })) });
  return { macros, address: `/files/${id}/unlocked/${key}`, pdf: !!pdf, minutes: unlocked.minutes };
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

/** What the page needs to show drawings and 3D files, to explain search, and to change its settings. It only asks for them when somebody looks. */
const SCRIPTS: Record<string, string> = {
  '/viewer.js': 'viewer.js', '/explain.js': 'explain.js', '/settings.js': 'settings.js', '/three.module.js': 'node_modules/three/build/three.module.js', '/three.core.js': 'node_modules/three/build/three.core.js',
  '/OrbitControls.js': 'node_modules/three/examples/jsm/controls/OrbitControls.js',
};

/** Browsers keep the scripts for a while. A new version has another address, so that nobody gets an old one with a new page. */
const scripts = ['viewer.js', 'explain.js', 'settings.js'];
const VERSION = createHash('sha256').update(Buffer.concat(await Promise.all(scripts.map((f) => readFile(join(import.meta.dirname, f)))))).digest('hex').slice(0, 12);
const pageHtml = async () => scripts.reduce((html, f) => html.replaceAll(`'/${f}'`, `'/${f}?v=${VERSION}'`), await readFile(join(import.meta.dirname, 'page.html'), 'utf8'));

let office: { ready: Promise<boolean>; until: number } | undefined;
const officeReady = () => {
  if (!office || office.until < Date.now()) office = { ready: ask('pdf', {}).then((a) => !!a.ready, () => false), until: Date.now() + 10_000 };
  return office.ready;
};

async function answer(request: IncomingMessage, response: ServerResponse) {
  const url = new URL(request.url!, 'http://localhost');
  const json = (status: number, body: object) => void response.writeHead(status, { 'content-type': 'application/json' }).end(JSON.stringify(body));
  // Everything somebody sees as a person has that in its address, such as /as/peter/search, also pictures and frames.
  const [, as, rest] = /^\/as\/([^/]*)(\/.*)$/.exec(url.pathname) ?? [];
  if (rest) url.pathname = rest;
  const readOnly = !!READ_ONLY || as !== undefined; // A key that sees only some of the files can't write.
  const [, part, id = '', view = '', key = ''] = url.pathname.split('/');
  const speir = await speirFor(request, as);
  const files = filesOf(speir);

  if (request.method === 'GET' && url.pathname === '/') {
    response.writeHead(200, { 'content-type': 'text/html; charset=utf-8', 'cache-control': 'no-cache' }).end(await pageHtml());
  } else if (request.method === 'GET' && SCRIPTS[url.pathname]) {
    response.writeHead(200, { 'content-type': 'text/javascript; charset=utf-8', 'content-encoding': 'gzip', 'cache-control': 'max-age=3600' }).end(await promisify(gzip)(await readFile(join(import.meta.dirname, SCRIPTS[url.pathname]!))));
  } else if (request.method === 'POST' && part === 'files' && isId(id) && view === 'unlock') {
    if (!fromHere(request)) return json(403, { error: 'Not from here' });
    const record = await files.get(id);
    if (!record) throw new Problem('There is no such file');
    response.setHeader('cache-control', 'no-store');
    json(200, await unlock(request, id, record));
  } else if (request.method === 'DELETE' && part === 'files' && isId(id) && view === 'unlocked') {
    if (!fromHere(request)) return json(403, { error: 'Not from here' });
    unlocked.lock(id, key);
    json(200, { id });
  } else if (request.method === 'GET' && url.pathname === '/settings') {
    json(200, { settings: settings.now, defaults: DEFAULTS, version: settings.version, versions: settings.versions, canSave: settings.canSave, facets: Object.fromEntries(Object.entries(KINDS).map(([name, { label }]) => [name, label])) });
  } else if (request.method === 'POST' && url.pathname === '/settings') {
    if (!fromHere(request)) return json(403, { error: 'Not from here' });
    const { password, settings: wanted, version } = await jsonOf(request);
    await settings.save(password, checked(wanted), version);
    json(200, { version: settings.version });
  } else if (request.method === 'GET' && url.pathname === '/people') {
    json(200, { people: [...people].map(([id, person]) => ({ id, ...person, key: keyFor(person.projects) })) });
  } else if (readOnly && !['GET', 'HEAD'].includes(request.method!) && url.pathname !== '/search') {
    json(403, { error: 'Files can\'t be added or removed here' });
  } else if (['GET', 'POST'].includes(request.method!) && url.pathname === '/search') {
    // With POST, somebody tries settings of their own.
    const own = request.method === 'POST' ? checked((await jsonOf(request)).settings) : settings.now;
    const text = url.searchParams.get('q')?.replace(/^\s+/, '');
    const chosen = chosenIn(url.searchParams);
    const after = afterOf(url.searchParams.get('after'));
    const alone = !!after || url.searchParams.has('alone'); // The next part of a list has the same facets.
    const [{ page, next, facets, took }, exact, projects] = await Promise.all([searchWithFacets(speir, files, {
      text, chosen, settings: own, alone, after,
      select: ['file', 'project', 'kind', 'ending', 'title', 'show', 'exact', 'note', 'facts', 'sheets', 'size', 'date', 'from', 'to', 'attachments', 'link', 'locked', 'macros', 'made'], // Not the HTML and the text of every result.
      size: 100,
    }), officeReady(), text && !alone && !chosen.has('project') ? projectsLike(speir, text) : []]);
    const names = await named(speir, [...chosen.get('project') ?? [], ...page.hits.flatMap((h) => h.record.project ?? []), ...facets.find((f) => f.name === 'project')?.values.map((v) => v.value) ?? []]);
    json(200, {
      total: page.total, took, facets, projects, names, exact, readOnly, next,
      hits: page.hits.map((h) => (h.record.locked && passwords.has(h.record.file) ? { ...h, password: passwords.get(h.record.file) } : h)),
    });
  } else if (part === 'files' && isId(id) && ['GET', 'HEAD', 'DELETE'].includes(request.method!)) {
    if (request.method === 'DELETE' && !fromHere(request)) return json(403, { error: 'Not from here' });
    const record = await files.get(id);
    if (!record) throw new Problem('There is no such file');
    if (request.method === 'DELETE') {
      await files.delete(id, { refresh: true });
      changed();
      unlocked.lock(id);
      await Promise.all(['', '.pdf', ...(record.sheets ?? ['']).map((_, i) => `.look${i}`)].map((end) => original(id) + end).map((f) => rm(f, { force: true })));
      return json(200, { id });
    }
    if (view === 'unlocked') {
      const file = unlocked.get(id, key, request.method === 'HEAD');
      response.setHeader('cache-control', 'no-store');
      if (!file) throw new Problem('Type the password again to see it');
      response.writeHead(200, { ...(file.type === 'application/pdf' ? { 'content-disposition': 'inline', 'referrer-policy': 'no-referrer' } : framed()), 'content-type': file.type, 'content-length': file.data.length, 'x-content-type-options': 'nosniff' }).end(file.data);
    } else if (view === 'page') response.writeHead(200, framed(url.searchParams.has('pictures'))).end(pageOf(record.made && record.kind === 'sheet' ? { ...record, ...readTable(record.text) } : record));
    else if (view === 'exact') await exact(response, id, record);
    else if (view === 'look') await look(response, id, record, Number(url.searchParams.get('sheet')) || 0);
    else if (view === 'original') await send(request, response, id, record, url.searchParams.has('save'));
    else throw new Problem('There is no such view');
  } else if (request.method === 'POST' && url.pathname === '/files') {
    if (!fromHere(request)) return json(403, { error: 'Not from here' });
    const link = url.searchParams.get('link');
    const name = (url.searchParams.get('name') ?? '').replace(/^.*[/\\]/s, '').slice(-200) || 'unnamed';
    const project = url.searchParams.get('project') || undefined;
    if (project && !isProject(project)) throw new Problem('That can\'t be the id of a project');
    const saved = link ? { id: idOf(project ? `${project}/${link}` : link), upload: { link, ...(project && { project }) } } : await keep(name, new Date(Number(url.searchParams.get('date')) || Date.now()), request, undefined, project);
    try { await files.put(saved.id, saved.upload, { refresh: true }); } catch (e) {
      if (!link && !(await files.has(saved.id).catch(() => true))) await rm(original(saved.id), { force: true });
      throw e;
    }
    changed();
    json(201, { id: saved.id });
  } else json(404, { error: 'There is nothing here' });
}

/**
 * What was sent, or nothing if it's longer than this. The rest of it is read too, and thrown away: browsers send their next
 * request on the same connection, and that one would wait behind it.
 */
async function textOf(request: IncomingMessage, most: number): Promise<string | undefined> {
  let text = '';
  for await (const part of request.setEncoding('utf8')) if (text.length <= most) text += part;
  return text.length > most ? undefined : text;
}

/** Settings are small, so nobody needs to send more. */
async function jsonOf(request: IncomingMessage): Promise<any> {
  const body = await textOf(request, 200_000);
  if (body === undefined) throw new Wrong('That\'s too much');
  try { return Object(JSON.parse(body)); } catch { throw new Wrong('That isn\'t JSON'); }
}

/** Another website open in the same browser could send things here too. */
const fromHere = (request: IncomingMessage) => ['same-origin', undefined].includes(request.headers['sec-fetch-site'] as string | undefined);

await mkdir(ORIGINALS, { recursive: true });
await speir.ready();
await settings.read();
if (process.argv[2]) {
  const started = Date.now();
  const ids = new WeakMap<Upload, string>();
  const everything = async function* () { for await (const { id, upload } of everythingIn(process.argv[2]!)) { ids.set(upload, id); yield upload; } };
  // Few at a time, because LibreOffice needs seconds for each old Office file.
  const saved = await filesOf(speir).putMany(everything(), { id: (u) => ids.get(u)!, batch: 20, refresh: true }).catch((e) => {
    if (!(e instanceof BulkError)) throw e;
    for (const { record, error } of e.failed as { record: Upload; error: Error }[]) console.log(`Not saved: ${record.link ?? record.file}: ${error instanceof SpeirError ? error.reason : error.message}`);
    return e.saved;
  });
  console.log(`Saved ${saved} files in ${((Date.now() - started) / 1000).toFixed(1)} seconds`);
}
createServer((request, response) => {
  answer(request, response).catch((e) => {
    const known = e instanceof Problem || e instanceof Wrong || (e instanceof SpeirError && e.status < 500) || /isn't in a folder|Can't open|answered with status/.test(e.message);
    if (!known) console.error(e);
    if (response.headersSent) return void response.destroy();
    const error = !known ? 'Something went wrong. The log has the details' : e instanceof SpeirError ? e.reason : e.message;
    // Views are shown in a frame, where people read them.
    if (request.method === 'GET' && /^(\/as\/[^/]*)?\/files\//.test(request.url!)) response.writeHead(known ? 404 : 500, { 'content-type': 'text/plain; charset=utf-8' }).end(error);
    else response.writeHead(known ? 400 : 500, { 'content-type': 'application/json' }).end(JSON.stringify({ error }));
  });
}).listen(Number(PORT), HOST, () => console.log(`Open http://localhost:${PORT}`));
