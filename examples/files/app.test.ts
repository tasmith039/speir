// The whole thing: Speir, the processor and the app, each running as it would for you.
import assert from 'node:assert/strict';
import { type ChildProcess, execFileSync, spawn } from 'node:child_process';
import { once } from 'node:events';
import { chmodSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { createServer } from 'node:http';
import { connect } from 'node:net';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { after, before, test } from 'node:test';
import { Speir } from '../../node/src/index.ts';
import { freePort, Server } from '../../node/test/server.ts';
import type { Facet } from './facets.ts';
import { DEFAULTS, type Settings } from './settings.ts';
import { dxfLine, dxfText, makeDxf, makeExcel, makeLocked, lockOldSlides, makePdf, makeStl, makeWord, paragraph, PICTURE, withMacros } from './sample.ts';

const dir = mkdtempSync(join(tmpdir(), 'speir-files-'));
const running: ChildProcess[] = [];
const ORIGINALS = join(dir, 'originals');
const DEMO = join(dir, 'demo');
const PDF = makePdf('from LibreOffice');
let speir: Server;
let at: string;
let office: string;
let share: string;
let common: Record<string, string>;

async function start(program: string, env: Record<string, string>, ...args: string[]): Promise<string> {
  const port = await freePort();
  const child = spawn(process.execPath, [join(import.meta.dirname, program), ...args], { env: { ...process.env, ...common, ...env, PORT: String(port) }, stdio: ['ignore', 'pipe', 'inherit'] });
  running.push(child);
  for await (const line of child.stdout!) if (/ on port |Open http/.test(String(line))) break;
  return `http://127.0.0.1:${port}`;
}

before(async () => {
  // LibreOffice and a file server, or something like them.
  const fake = createServer(async (request, response) => {
    const url = request.url!;
    if (url === '/health') return response.end('{}');
    if (url === '/forms/libreoffice/convert') {
      const form = await new Response(request as any, { headers: { 'content-type': request.headers['content-type']! } }).formData();
      const file = form.get('files') as File;
      const inside = Buffer.from(await file.arrayBuffer());
      const lockedSlides = Buffer.from('dfc4d1f3', 'hex');
      const locked = !form.get('password') && ['Contract carpenter.doc', 'Cash box 2011.xls'].some((name) => inside.equals(readFileSync(join(import.meta.dirname, 'demo-old', name))));
      return locked || inside.includes('damaged') || inside.includes(lockedSlides) ? response.writeHead(400).end('no') : response.setHeader('x-name', file.name).end(PDF);
    }
    if (request.headers.authorization !== 'Bearer share') return response.writeHead(200, { 'content-type': 'text/html' }).end('<form>Log in</form>');
    if (url === '/share/12') return response.writeHead(200, { 'content-type': 'application/octet-stream', 'content-disposition': 'attachment; filename="plan.docx"' }).end(makeWord(paragraph('linked words')));
    response.writeHead(200, { 'content-type': 'application/pdf' }).end(makePdf('linked manual'));
  }).listen(await freePort(), '127.0.0.1');
  await once(fake, 'listening');
  fake.unref();
  office = `http://127.0.0.1:${(fake.address() as { port: number }).port}`;
  share = `${office}/share/`;
  common = { OFFICE: office, LINKS: JSON.stringify({ [share]: { authorization: 'Bearer share' } }) };
  // And LibreDWG, which gets the options, then where to write the DXF, and then the .dwg file.
  const DWG2DXF = join(dir, 'dwg2dxf');
  writeFileSync(join(dir, 'converted.dxf'), makeDxf({ model: dxfLine(0, 0, 9, 9) + dxfText('from LibreDWG') }));
  writeFileSync(DWG2DXF, `#!/bin/sh\nfor from; do :; done\ngrep -q damaged "$from" && exit 1\ncp '${join(dir, 'converted.dxf')}' "$4"\nexit 1\n`);
  chmodSync(DWG2DXF, 0o755);
  const processor = await start('processor.ts', { DWG2DXF, UNLOCK_OLD_PPT: '1' });
  speir = await new Server({ SPEIR_PROCESSORS: `files=${processor}/`, SPEIR_PASSWORD: 'secret' }).start();
  common = { ...common, SPEIR_URL: speir.address, SPEIR_PASSWORD: 'secret', PROCESSOR: `${processor}/`, ORIGINALS };
  mkdirSync(join(dir, 'in/.git'), { recursive: true });
  writeFileSync(join(dir, 'in/notes.txt'), 'a note about slates');
  writeFileSync(join(dir, 'in/.git/config'), 'hidden');
  at = await start('app.ts', {}, join(dir, 'in'));
});
after(async () => {
  for (const p of running) p.kill();
  await speir?.end();
  rmSync(dir, { recursive: true });
});

const add = async (what: Record<string, string>, body?: Buffer | string) => (await fetch(`${at}/files?${new URLSearchParams(what)}`, { method: 'POST', body: body as any })).json() as Promise<{ id: string; error?: string }>;
const search = async (query: string) => (await fetch(`${at}/search?${query}`)).json() as Promise<any>;
const get = (path: string, headers = {}) => fetch(at + path, { headers });

test('a folder is saved without its hidden files, and found by its words', async () => {
  const { total, hits } = await search('q=slate');
  assert.deepEqual([total, hits[0].record.file, hits[0].record.kind], [1, 'notes.txt', 'text']);
  assert.equal((await search('q=')).total, 1);
});

test('a file can be added, found by a word in its name, looked at, saved and removed', async () => {
  const file = makeWord(paragraph('<b>forty</b> slates'));
  const { id } = await add({ name: '../../x/Roof-plan_2026.docx', date: '86400000' }, file);
  const { hits: [hit] } = await search('q=plan&type=docx');
  assert.deepEqual([hit.id, hit.record.file, hit.record.size, hit.record.date], [id, 'Roof-plan_2026.docx', file.length, '1970-01-02T00:00:00.000Z']);
  assert.equal((await search('q=plan&type=msg')).total, 0);

  const page = await get(`/files/${id}/page`);
  assert.match(page.headers.get('content-security-policy')!, /^sandbox allow-popups allow-popups-to-escape-sandbox; default-src 'none'; style-src 'unsafe-inline'; img-src data:$/);
  assert.match(await page.text(), /<!--email_off--><main>.*&lt;b&gt;forty.*<\/main><!--\/email_off-->$/s);
  const original = await get(`/files/${id}/original/x.docx`);
  assert.deepEqual([original.headers.get('content-type'), original.headers.get('content-disposition'), original.headers.get('x-content-type-options')], ['application/octet-stream', 'attachment; filename*=UTF-8\'\'Roof-plan_2026.docx', 'nosniff']);
  assert.ok(Buffer.from(await original.arrayBuffer()).equals(file));

  assert.equal((await fetch(`${at}/files/${id}`, { method: 'DELETE', headers: { 'sec-fetch-site': 'cross-site' } })).status, 403);
  assert.equal((await fetch(`${at}/files/${id}`, { method: 'DELETE' })).status, 200);
  assert.deepEqual([(await get(`/files/${id}/original`)).status, readdirSync(ORIGINALS).includes(id)], [404, false]);
});

test('the browser only gets files to show that are safe to show', async () => {
  for (const [name, type, how] of [['a.html', 'application/octet-stream', 'attachment'], ['a.svg', 'image/svg+xml', 'inline'], ['a.png', 'image/png', 'inline'], ['a.pdf', 'application/pdf', 'inline'], ['a.js', 'application/octet-stream', 'attachment']] as const) {
    const { id } = await add({ name }, `<svg xmlns="http://www.w3.org/2000/svg"><script>alert('${name}')</script></svg>`);
    const { headers } = await get(`/files/${id}/original`);
    assert.deepEqual([headers.get('content-type'), headers.get('content-disposition')!.split(';')[0], headers.get('x-content-type-options')], [type, how, 'nosniff'], name);
    if (type !== 'application/pdf') assert.match(headers.get('content-security-policy')!, /^sandbox; default-src 'none'/, name);
  }
});

test('players can ask for a part', async () => {
  const { id } = await add({ name: 'talk.mp3' }, '0123456789');
  const part = async (range: string) => { const r = await get(`/files/${id}/original`, { range }); return [r.status, r.headers.get('content-range'), await r.text()]; };
  assert.deepEqual(await part('bytes=2-4'), [206, 'bytes 2-4/10', '234']);
  assert.deepEqual(await part('bytes=7-'), [206, 'bytes 7-9/10', '789']);
  assert.deepEqual(await part('bytes=-3'), [206, 'bytes 7-9/10', '789']);
  assert.deepEqual(await part('bytes=5-99'), [206, 'bytes 5-9/10', '56789']);
  assert.deepEqual(await part('bytes=10-'), [416, 'bytes */10', '']);
  assert.deepEqual(await part(''), [200, null, '0123456789']);
  const { id: empty } = await add({ name: 'nothing.mp3' }, '');
  assert.deepEqual([(await get(`/files/${empty}/original`)).status, await (await get(`/files/${empty}/original`)).text()], [200, '']);
});

test('drawings and 3D files are drawn when somebody looks at them', async () => {
  const { id } = await add({ name: 'plan.dxf' }, makeDxf({ model: dxfLine(0, 0, 9, 9), sheets: { 'A-01': dxfText('gutter detail') } }));
  const { hits: [hit] } = await search('q=gutter');
  assert.deepEqual([hit.id, hit.record.kind, hit.record.show, hit.record.sheets, hit.record.facts], [id, 'drawing', 'drawing', ['Model', 'A-01'], '9 × 9 mm']);
  for (let i = 0; i < 2; i++) { // The second time it was kept.
    const sheet = await get(`/files/${id}/look?sheet=1`);
    assert.deepEqual([sheet.status, sheet.headers.get('content-type'), sheet.headers.get('x-content-type-options')], [200, 'image/svg+xml', 'nosniff']);
    assert.match(sheet.headers.get('content-security-policy')!, /^sandbox; default-src 'none'/);
    assert.match(await sheet.text(), /^<svg.*>gutter detail</s);
  }
  for (const sheet of ['2', '-1', '1.5']) assert.equal((await get(`/files/${id}/look?sheet=${sheet}`)).status, 404, sheet);
  assert.ok(readdirSync(ORIGINALS).includes(`${id}.look1`));
  await fetch(`${at}/files/${id}`, { method: 'DELETE' });
  assert.deepEqual(readdirSync(ORIGINALS).filter((f) => f.startsWith(id)), []);

  const { id: foot } = await add({ name: 'foot.stl' }, makeStl([1, 2, 3]));
  const model = await get(`/files/${foot}/look`);
  assert.deepEqual([model.headers.get('content-type'), (await model.arrayBuffer()).byteLength > 12 * 36], ['application/octet-stream', true]);
  const { id: note } = await add({ name: 'no.txt' }, 'not a drawing');
  assert.equal((await get(`/files/${note}/look`)).status, 404);
  for (const script of ['/viewer.js', '/three.module.js', '/three.core.js', '/OrbitControls.js']) assert.equal((await get(script)).headers.get('content-type'), 'text/javascript; charset=utf-8', script);
});

test('LibreDWG reads .dwg files, and without it there is the picture that came with them', async () => {
  const { id } = await add({ name: 'site.dwg' }, 'AC1032 a drawing');
  const { hits: [hit] } = await search('q=libredwg');
  assert.deepEqual([hit.id, hit.record.kind, hit.record.show, hit.record.sheets], [id, 'drawing', 'drawing', ['Model']]);
  assert.match(await (await get(`/files/${id}/look`)).text(), /from LibreDWG/);
  await add({ name: 'broken.dwg' }, 'AC1032 damaged');
  assert.deepEqual((({ show, note }) => [show, note])((await search('q=broken')).hits[0].record), ['none', 'Only its name is searched, because LibreDWG can\'t read it']);
  const without = await start('processor.ts', { DWG2DXF: join(dir, 'nothing') });
  const answer = await (await fetch(without, { method: 'POST', body: JSON.stringify({ pipeline: 'files', docs: [{ _source: { file: 'a.dwg', data: Buffer.from('AC1032').toString('base64') } }] }) })).json() as any;
  assert.equal(answer.docs[0]._source.note, 'Only its name is searched, because LibreDWG isn\'t installed');
});

test('LibreOffice reads old files, and shows new ones on paper', async () => {
  const { id } = await add({ name: 'old.doc' }, 'an old file');
  const { hits: [hit], exact } = await search('q=libreoffice');
  assert.deepEqual([hit.id, hit.record.kind, hit.record.show, exact], [id, 'document', 'pdf', true]);
  assert.ok(Buffer.from(await (await get(`/files/${id}/exact`)).arrayBuffer()).equals(PDF));
  const damaged = await add({ name: 'older.xls' }, 'damaged');
  assert.match((await search('q=older')).hits[0].record.note, /^Only its name is searched, because LibreOffice can't read it/);
  assert.equal((await get(`/files/${damaged.id}/exact`)).status, 404);
  const { id: text } = await add({ name: 'no.txt' }, 'no paper');
  assert.equal((await get(`/files/${text}/exact`)).status, 404);
});

test('links are opened when they are saved, and again to look at them', async () => {
  const { id } = await add({ link: `${share}12` });
  const { hits: [hit] } = await search('q=linked words');
  assert.deepEqual([hit.id, hit.record.file, hit.record.kind, hit.record.link], [id, 'plan.docx', 'document', `${share}12`]);
  const pdf = await add({ link: `${share}manual` });
  assert.ok(Buffer.from(await (await get(`/files/${pdf.id}/original`)).arrayBuffer()).equals(makePdf('linked manual')));
  assert.match((await add({ link: `${office}/secret` })).error!, /isn't in a folder this processor may open/);
});

test('a person with a key of their own can\'t see or open the files of others', async () => {
  const { id: theirs } = await add({ name: 'theirs.pdf' }, makePdf('private'));
  const { id: drawing } = await add({ name: 'theirs.dxf' }, makeDxf({ model: dxfLine(0, 0, 1, 1) }));
  assert.equal((await get(`/files/${drawing}/look`)).status, 200); // So it's kept.
  const { id: mine } = await add({ name: 'mine.png' }, PICTURE);
  const files = new Speir(speir.address, { password: 'secret' }).index<{ kind: string }>('files-example', { kind: 'keyword' });
  const { key } = await files.createKey({ name: 'Ann', where: { kind: 'picture' } });
  const hers = await start('app.ts', { SPEIR_KEY: key });
  const status = async (id: string, view: string, method = 'GET') => (await fetch(`${hers}/files/${id}/${view}`, { method })).status;
  assert.deepEqual([await status(mine, 'original'), await status(theirs, 'original'), await status(theirs, 'page'), await status(theirs, 'exact'), await status(drawing, 'look')], [200, 404, 404, 404, 404]);
  assert.equal(((await (await fetch(`${hers}/search?q=private`)).json()) as any).total, 0);
  assert.notEqual(await status(theirs, '', 'DELETE'), 200);
  assert.notEqual(await status(mine, '', 'DELETE'), 200); // The key only reads.
  assert.equal((await get(`/files/${theirs}/original`)).status, 200);
});

test('READ_ONLY shows files, but nobody can add or remove any', async () => {
  execFileSync(process.execPath, [join(import.meta.dirname, 'demo.ts'), DEMO]);
  const only = await start('app.ts', { READ_ONLY: '1' }, DEMO);
  const { total, readOnly, hits } = await (await fetch(`${only}/search?q=telescope`)).json() as any;
  assert.ok(readOnly && total >= 8, `${total} files`);
  for (const [path, method] of [['/files?name=x.txt', 'POST'], ['/files?link=https://example.com/', 'POST'], [`/files/${hits[0].id}`, 'DELETE']] as const) {
    const answer = await fetch(only + path, { method, ...(method === 'POST' && { body: 'x' }) });
    assert.deepEqual([answer.status, await answer.json()], [403, { error: 'Files can\'t be added or removed here' }]);
  }
  assert.equal((await fetch(`${only}/files/${hits[0].id}/original`)).status, 200);
  assert.equal((await search('q=')).readOnly, false);
});

test('every file of the demo can be read, and a 3D file is kept once', async () => {
  const { facets } = await search('q=') as { facets: Facet[] };
  const hits = (await Promise.all(facets.find((f) => f.name === 'type')!.values.map(({ value }) => search(`q=&type=${value}`)))).flatMap((r) => r.hits as { id: string; record: { file: string; project?: string; kind: string; show: string; note?: string; locked?: true } }[]);
  const demo = hits.filter((h) => h.record.project);
  assert.deepEqual(demo.map(({ record }) => `${record.project}/${record.file}`).sort(), readdirSync(DEMO).filter((p) => !p.startsWith('.')).flatMap((p) => readdirSync(join(DEMO, p)).map((f) => `${p}/${f}`)).sort());
  assert.equal(demo.length, 144);
  for (const { id, record } of demo) {
    if (record.locked) continue; // The test below opens them.
    assert.deepEqual([record.show === 'none', record.note], [false, record.file === 'Ceiling planets.3mf' ? 'Also in it: How to hang them.pdf' : undefined], record.file);
    if (['drawing', 'model'].includes(record.show)) for (const sheet of record.show === 'model' ? [0, 1, 2] : [0]) assert.equal((await get(`/files/${id}/look?sheet=${sheet}`)).status, 200, record.file);
    if (record.show === 'model') assert.deepEqual(readdirSync(ORIGINALS).filter((f) => f.startsWith(`${id}.`)), [`${id}.look0`]);
  }
});

test('the files of the demo in other languages are found by their words', async () => {
  for (const [word, file] of [['dachfenster', 'Angebot Dachfenster.docx'], ['tempête', 'Le four est en mer.eml'], ['tempete', 'Le four est en mer.eml'], ['gaviotas', 'Reparación de la lámpara.md'], ['星座', 'プラネタリウムの使い方.docx'], ['الملعب', 'رسالة من الجيران.txt']] as const) {
    const { hits } = await search(`q=${encodeURIComponent(word)}`) as { hits: { id: string; record: { file: string } }[] };
    assert.equal(hits[0]?.record.file.normalize('NFC'), file.normalize('NFC'), word);
  }
  // And picked by it. What's picked doesn't change the counts of the others.
  const { total, hits, facets } = await search('q=&project=P-1003&language=fr') as { total: number; hits: { record: { file: string } }[]; facets: Facet[] };
  const values = facets.find((f) => f.name === 'language')!.values;
  assert.deepEqual([total, hits[0]!.record.file, values.map((v) => v.value), values[0]!.count > 5], [1, 'Le four est en mer.eml', ['en', 'fr'], true]);
});

test('a file with a password is shown to whoever knows it, and nothing in it is saved', async () => {
  const unlock = async (id: string, password: string, headers = {}) => { const r = await fetch(`${at}/files/${id}/unlock`, { method: 'POST', body: password, headers }); return [r.status, await r.json() as any, r.headers.get('cache-control')] as const; };
  const inside = makeExcel([{ name: 'Secret', rows: [['quokka', '<script>alert(1)</script>']] }]);
  const { id } = await add({ name: 'Plans.xlsm' }, makeLocked(withMacros(inside), 'sésame'));
  const { hits: [hit] } = await search('q=plans');
  assert.deepEqual([hit.id, hit.record.locked, hit.record.show, hit.record.note], [id, true, 'none', 'Only its name is searched, because it\'s protected with a password']);
  assert.equal(hit.record.macros, undefined); // It isn't known before it's open.

  assert.deepEqual((await unlock(id, 'sesame')).slice(0, 2), [400, { error: 'That isn\'t the password' }]);
  assert.deepEqual((await unlock(id, 'x'.repeat(5000))).slice(0, 2), [400, { error: 'That isn\'t the password' }]);
  assert.equal((await unlock(id, 'sésame', { 'sec-fetch-site': 'cross-site' }))[0], 403);
  const [status, { address, macros, pdf, minutes }, cache] = await unlock(id, 'sésame');
  assert.deepEqual([status, macros, pdf, minutes, cache], [200, true, false, 5, 'no-store']);
  assert.equal((await get(address.replace(id, '0'.repeat(32)))).status, 404);
  const other = (await add({ name: 'other.txt' }, 'another file')).id;
  assert.equal((await get(address.replace(id, other))).status, 404); // An address is only for its own file.
  const shown = await get(address);
  assert.match(shown.headers.get('content-security-policy')!, /^sandbox allow-popups allow-popups-to-escape-sandbox; default-src 'none'; style-src 'unsafe-inline'; img-src data:$/);
  assert.equal(shown.headers.get('cache-control'), 'no-store');
  assert.match(await shown.text(), /quokka<\/td><td>&lt;script&gt;/);

  // The same tab can open it again. Somebody else types the password, and gets an address of their own.
  assert.equal((await fetch(at + address, { method: 'HEAD' })).status, 200);
  assert.equal((await get(address)).status, 200);
  const second = (await unlock(id, 'sésame'))[1].address;
  assert.notEqual(second, address);
  assert.equal((await fetch(at + address, { method: 'DELETE', headers: { 'sec-fetch-site': 'cross-site' } })).status, 403);
  assert.equal((await fetch(at + address, { method: 'DELETE' })).status, 200); // "Lock it now".
  assert.deepEqual([(await get(address)).status, (await get(second)).status], [404, 200]);

  assert.equal((await search('q=quokka')).total, 0);
  assert.doesNotMatch(await (await get(`/files/${id}/page`)).text(), /quokka/);
  for (const f of readdirSync(ORIGINALS, { withFileTypes: true })) assert.ok(!readFileSync(join(ORIGINALS, f.name)).includes('quokka'), f.name);
  const [open] = (await search('q=forty')).hits; // Nothing to unlock.
  if (open) assert.equal((await unlock(open.id, 'x'))[0], 400);
});

test('Excel\'s own password isn\'t asked for, and macros are mentioned', async () => {
  await add({ name: 'Everyone.xlsx' }, makeLocked(makeExcel([{ name: 'A', rows: [['wombat']] }]), 'VelvetSweatshop'));
  const { hits: [hit] } = await search('q=wombat');
  assert.deepEqual([hit.record.file, hit.record.show, hit.record.locked, hit.record.macros], ['Everyone.xlsx', 'page', undefined, undefined]);
  await add({ name: 'Order form.xlsm' }, withMacros(makeExcel([{ name: 'A', rows: [['numbat']] }])));
  assert.equal((await search('q=numbat')).hits[0].record.macros, true);
});

test('the page of a demo tells the passwords, and its made-up records have no file', async () => {
  const env = { INDEX: 'demo' };
  const DEMO_PASSWORDS = join(DEMO, '.passwords.json');
  execFileSync(process.execPath, [join(import.meta.dirname, 'demo-records.ts'), '300'], { env: { ...process.env, ...common, ...env } });
  const demo = await start('app.ts', { ...env, READ_ONLY: '1', DEMO_PASSWORDS }, DEMO);
  const find = async (query: string) => await (await fetch(`${demo}/search?${query}`)).json() as any;
  const all = await find('q=');
  assert.deepEqual([all.total, all.hits[0].record.file, all.hits[1].record.made], [444, 'Welcome.md', undefined]); // Newest first, and those are the files.
  assert.equal((await find('q=&has=file')).total, 144);
  // The made-up ones are in English, also those from before files had a language.
  const [english, files] = [await find('q=&language=en'), await find('q=&language=en&has=file')];
  assert.deepEqual([english.total - files.total, english.facets.find((f: any) => f.name === 'language').values[0]], [300, { value: 'en', count: english.total }]);

  const { hits: locked } = await find('q=&has=password');
  assert.equal(locked.length, 8);
  for (const { id, record, password } of locked) {
    const { address, pdf, macros } = await (await fetch(`${demo}/files/${id}/unlock`, { method: 'POST', body: password })).json() as any;
    const shown = await fetch(demo + address);
    assert.deepEqual([shown.status, shown.headers.get('content-type'), shown.headers.get('cache-control')], [200, /\.(doc|xls|ppt)$/.test(record.file) ? 'application/pdf' : 'text/html; charset=utf-8', 'no-store'], record.file);
    assert.equal(pdf, shown.headers.get('content-type') === 'application/pdf');
    assert.equal((await fetch(demo + address, { method: 'DELETE' })).status, 200); // Also with READ_ONLY.
    assert.equal(macros, record.file.endsWith('m'));
  }
  assert.equal((await search('q=wages')).hits.some((h: any) => 'password' in h), false); // Only where the demo says so.
  assert.deepEqual((await find('q=&has=macros')).hits.map((h: any) => h.record.file).sort(), ['Letter with a date.docm', 'Old order form with a macro.xls', 'Order form.xlsm', 'Price labels.docm', 'Time sheet.xlsm', 'Window screen.pptm']);

  const made = await find('q=&type=csv&type=eml');
  for (const kind of ['sheet', 'mail']) {
    const { id } = made.hits.find((h: any) => h.record.made && h.record.kind === kind);
    assert.match(await (await fetch(`${demo}/files/${id}/page`)).text(), kind === 'sheet' ? /<td[^>]*>How many<\/td>/ : /<pre>Hello /);
    assert.equal((await fetch(`${demo}/files/${id}/original`)).status, 404);
  }

  // Making the files again leaves the records, and the records are only made once.
  execFileSync(process.execPath, [join(import.meta.dirname, 'demo.ts'), DEMO, '--fresh'], { env: { ...process.env, ...common, ...env } });
  assert.equal((await find('q=')).total, 300);
  assert.match(String(execFileSync(process.execPath, [join(import.meta.dirname, 'demo-records.ts'), '300'], { env: { ...process.env, ...common, ...env } })), /All 300 records are there/);
});

test('UNLOCK_OLD_PPT opens old PowerPoint files with a password', async () => {
  const slides = lockOldSlides(readFileSync(join(import.meta.dirname, 'demo-old/Tour of the mill 2012.ppt')), 'sésame');
  await add({ name: 'Old plans.ppt' }, slides);
  const { hits: [{ id, record }] } = await search('q=old+plans');
  assert.deepEqual([record.locked, record.exact, record.note], [true, true, 'Only its name is searched, because it\'s protected with a password']);
  const unlock = async (body: string) => await (await fetch(`${at}/files/${id}/unlock`, { method: 'POST', body })).json() as any;
  assert.deepEqual(await unlock('wrong'), { error: 'That isn\'t the password' });
  assert.equal(Buffer.from(await (await get((await unlock('sésame')).address)).arrayBuffer()).compare(PDF), 0);

  // Without it, they're only saved.
  const other = await start('processor.ts', { UNLOCK_OLD_PPT: '' });
  const answer = await (await fetch(other, { method: 'POST', body: JSON.stringify({ pipeline: 'files', docs: [{ _source: { file: 'Old plans.ppt', data: slides.toString('base64') } }] }) })).json() as any;
  assert.equal(answer.docs[0]._source.locked, undefined);
  assert.match(answer.docs[0]._source.note, /only PowerPoint can open one this old/);
});

test('a project has its own files, and its own place for new ones', async () => {
  const [eml, all] = await Promise.all([search('q=cracked&project=P-1004'), search('q=')]);
  assert.deepEqual([eml.total, eml.hits[0].record.project, eml.names['P-1004'].name], [1, 'P-1004', 'North Point Lighthouse']);
  const projects = all.facets.find((f: any) => f.name === 'project').values;
  assert.deepEqual([projects.length, projects.find((p: any) => p.value === 'P-1002').count, all.names['P-1002'].client], [8, 24, 'Riverside School']);
  // Inside one, everything is counted without the others, and there are no others to pick.
  const { total, facets, hits } = await search('q=&project=P-1002');
  assert.deepEqual([total, new Set(hits.map((h: any) => h.record.project)).size, facets.map((f: any) => f.name)], [24, 1, ['type', 'language', 'has', 'year', 'size', 'person']]);
  assert.deepEqual(facets[0].values.find((v: any) => v.value === 'png'), { value: 'png', count: 5 });
  assert.equal((await search('q=skylight&project=P-1002')).total, 0);
  assert.deepEqual([(await search('q=&project=P-9999')).total, (await search('q=&project=P-9999')).names], [0, {}]);

  // They're found by their number, their name and who they're for, also while somebody is still typing.
  const found = async (q: string) => (await search(`q=${encodeURIComponent(q)}`)).projects.map((p: any) => p.id);
  assert.deepEqual([await found('P-1004'), await found('lighth'), await found('peter hall'), await found('riverside star'), await found('quetzal')], [['P-1004'], ['P-1004'], ['P-1003'], ['P-1002'], []]);
  assert.deepEqual((await search('q=lighth&project=P-1004')).projects, []);

  // The same file in two projects is there twice, and each of them can be removed.
  const same = 'a pangolin in the attic';
  const [none, one, two] = [await add({ name: 'pangolin.txt' }, same), await add({ name: 'pangolin.txt', project: 'P-1001' }, same), await add({ name: 'pangolin.txt', project: 'P-7' }, same)];
  assert.equal(new Set([none.id, one.id, two.id]).size, 3);
  assert.deepEqual([(await search('q=pangolin')).total, (await search('q=pangolin&project=P-1001')).hits.map((h: any) => h.id)], [3, [one.id]]);
  assert.equal((await fetch(`${at}/files/${one.id}`, { method: 'DELETE' })).status, 200);
  assert.equal(await (await get(`/files/${two.id}/original/x`)).text(), same);
  assert.match((await add({ name: 'x.txt', project: '../x' }, 'x')).error!, /can't be the id of a project/);
});

test('a key for one project sees nothing of the others', async () => {
  const files = new Speir(speir.address, { password: 'secret' }).index<{ project: string }>('files-example', { project: 'keyword' });
  const { key } = await files.createKey({ name: 'Rita', where: { project: 'P-1002' } });
  const hers = await start('app.ts', { SPEIR_KEY: key });
  const seen = async (query: string) => (await fetch(`${hers}/search?${query}`)).json() as Promise<any>;
  const all = await seen('q=');
  assert.equal(all.error, undefined);
  assert.deepEqual([all.total, all.facets[0].values, (await seen('q=&project=P-1004')).total, (await seen('q=lighthouse')).projects], [24, [{ value: 'P-1002', count: 24 }], 0, []]);
});

test('a demo can be seen as other people, each with a key for their projects', async () => {
  const demo = await start('app.ts', { VIEW_AS: join(DEMO, '.people.json') });
  const ask = async (path: string, options = {}) => (await fetch(demo + path, options)).json() as Promise<any>;
  const { people } = await ask('/people');
  assert.deepEqual(people.map((p: any) => p.id), ['peter', 'rita', 'omar', 'mia', 'sam']);
  const all = await ask('/search?q=');
  for (const { id, projects } of people) {
    const { total, facets, hits, names, readOnly } = await ask(`/as/${id}/search?q=`);
    const seen = facets.find((f: any) => f.name === 'project')?.values ?? [];
    const should = all.facets.find((f: any) => f.name === 'project').values.filter((v: any) => projects.includes(v.value));
    assert.deepEqual([seen, total, readOnly], [should, should.reduce((n: number, v: any) => n + v.count, 0), true], id);
    assert.ok(hits.every((h: any) => projects.includes(h.record.project)), id);
    assert.deepEqual(Object.keys(names).sort(), [...projects].sort(), id);
  }
  assert.equal((await ask('/as/sam/search?q=')).total, 0);

  // Also by its name, by its address, and by the id of a file.
  const theirs = (await ask('/search?q=&project=P-1004')).hits[0].id;
  const own = (await ask('/search?q=&project=P-1003')).hits[0].id;
  assert.deepEqual([(await ask('/as/peter/search?q=lighthouse')).projects, (await ask('/as/peter/search?q=&project=P-1004')).total], [[], 0]);
  assert.deepEqual((await ask('/as/peter/search?q=bakery')).projects.map((p: any) => p.id), ['P-1003']);
  for (const view of ['page', 'original', 'exact', 'look']) assert.equal((await fetch(`${demo}/as/peter/files/${theirs}/${view}`)).status, 404, view);
  assert.deepEqual([(await fetch(`${demo}/as/peter/files/${own}/original`)).status, (await fetch(`${demo}/as/mia/files/${theirs}/original`)).status], [200, 200]);

  // They can't change anything, and nobody else is somebody.
  assert.equal((await fetch(`${demo}/as/peter/files/${own}`, { method: 'DELETE' })).status, 403);
  assert.equal((await fetch(`${demo}/as/peter/files?name=x.txt`, { method: 'POST', body: 'x' })).status, 403);
  for (const nobody of ['ann', '', '__proto__', 'peter%2F']) assert.match((await ask(`/as/${nobody}/search?q=`)).error, /no such person/, nobody);

  // One key for the same projects, however often somebody asks.
  const { api_keys } = await new Speir(speir.address, { password: 'secret' }).request('GET', '/_security/api_key');
  assert.equal(api_keys.filter((k: any) => k.name === 'Projects: P-1003').length, 1);
  // Without VIEW_AS there's nobody to pick.
  assert.deepEqual([(await (await get('/people')).json()), (await search('q=')).total > 0, (await (await get('/as/peter/search?q=')).json() as any).error], [{ people: [] }, true, 'There is no such person']);
});

test('a list goes on after its last file, until all of them were there once', async () => {
  const many = await start('app.ts', { INDEX: 'many' });
  const ask = async (query: string) => (await fetch(`${many}/search?${query}`)).json() as Promise<any>;
  await ask('q=');
  // A lot of them are as good or as new as each other, and some have no date.
  const records = Array.from({ length: 230 }, (_, i) => ({ id: i.toString(16).padStart(32, '0'), file: `${i}.txt`, kind: 'text', ending: 'txt', show: 'page', text: i % 3 ? 'gutter' : 'gutter gutter', ...(i % 4 && { date: `202${i % 5}-01-01T00:00:00Z` }) }));
  const files = new Speir(speir.address, { password: 'secret' }).index('many');
  await files.putMany(records.map(({ id, ...record }) => ({ ...record, size: parseInt(id, 16) })), { id: (r) => r.size.toString(16).padStart(32, '0') });
  await files.refresh();
  for (const query of ['q=', 'q=gutter', 'q=gutter&type=txt']) {
    const seen: string[] = [];
    const parts: number[] = [];
    for (let next: unknown; ;) {
      const part = await ask(`${query}${next ? `&after=${encodeURIComponent(JSON.stringify(next))}` : ''}`);
      assert.equal(part.total, 230);
      assert.equal(part.facets.length > 0, !next); // They stay the same.
      parts.push(part.hits.length);
      seen.push(...part.hits.map((h: any) => h.id));
      if (!(next = part.next)) break;
    }
    assert.deepEqual([query, parts, new Set(seen).size], [query, [100, 100, 30], 230]);
  }
  for (const wrong of ['x', '[1]', '{}', '[[1],2]', '["x","y"]']) assert.ok((await ask(`q=&after=${encodeURIComponent(wrong)}`)).error, wrong);
});

test('files are counted and filtered by their type', async () => {
  const { id } = await add({ name: 'README' }, 'a readme without a type');
  const { facets } = await search('q=') as { facets: Facet[] };
  for (const type of ['msg', 'eml', 'stl', '']) assert.ok(facets.find((f) => f.name === 'type')!.values.some((t) => t.value === type && t.count >= 1), `.${type}`);
  assert.deepEqual([...new Set((await search('q=&type=msg&type=vcf')).hits.map((h: any) => h.record.ending))].sort(), ['msg', 'vcf']);
  assert.ok((await search('q=&type=')).hits.some((h: any) => h.id === id));
});

test('a search can be narrowed down, and what is picked does not change its own counts', async () => {
  const mail = (from: string, date: string) => `From: ${from} <${from.split(' ')[0]!.toLowerCase()}@example.com>\r\nSubject: Quetzal\r\nDate: ${date}\r\n\r\nabout the quetzal`;
  await add({ name: 'one.eml' }, mail('Zelda Quill', 'Mon, 02 Mar 2020 10:00:00 +0000'));
  await add({ name: 'two.eml' }, mail('Zelda Quill', 'Fri, 31 Dec 2021 23:30:00 +0000'));
  await add({ name: 'three.eml' }, mail('Yorick Vane', 'Sat, 01 Jan 2022 00:30:00 +0000'));
  await add({ name: 'quetzal.txt', date: String(Date.UTC(2020, 5, 1)) }, `quetzal ${'long '.repeat(3000)}`);
  const find = async (more: string) => {
    const { total, facets } = await search(`q=quetzal${more}`) as { total: number; facets: Facet[] };
    return [total, Object.fromEntries(facets.map((f) => [f.name, f.values.map((v) => `${v.value} ${v.count}`).join(', ')]))] as const;
  };
  assert.deepEqual(await find(''), [4, { project: '', type: 'eml 3, txt 1', language: '', has: 'file 4', year: '2022 1, 2021 1, 2020 2', size: 'small 3, medium 1', person: 'zelda@example.com 2, yorick@example.com 1' }]);
  // Two years: any of them. The years keep their counts, and everything else counts only what's left.
  assert.deepEqual(await find('&year=2021&year=2022'), [2, { project: '', type: 'eml 2', language: '', has: 'file 2', year: '2022 1, 2021 1, 2020 2', size: 'small 2', person: 'yorick@example.com 1, zelda@example.com 1' }]);
  // Two facets: both of them, and each counts with the other.
  assert.deepEqual(await find('&year=2020&type=eml'), [1, { project: '', type: 'eml 1, txt 1', language: '', has: 'file 1', year: '2022 1, 2021 1, 2020 1', size: 'small 1', person: 'zelda@example.com 1' }]);
  assert.equal((await find('&person=zelda@example.com&size=small'))[0], 2);
  assert.equal((await find('&size=medium'))[0], 1);
  assert.equal((await find('&has=file&has=password'))[0], 0); // Of these, all.
  for (const nonsense of ['year=soon', 'size=constructor', 'has=toString', 'language=xx', 'language=toString', 'type=no%22pe']) assert.equal((await find(`&${nonsense}`))[0], 0, nonsense);
  // What the front page counts is kept for a while, but not when something was added.
  const files = async () => (await search('q=') as { facets: Facet[] }).facets.find((f) => f.name === 'type')!.values.find((v) => v.value === 'eml')!.count;
  const before = await files();
  await add({ name: 'four.eml' }, mail('Zelda Quill', 'Mon, 02 Mar 2020 10:00:01 +0000'));
  assert.equal(await files(), before + 1);
});

/** A search with settings that somebody tries. */
const trying = async (query: string, change: Partial<Settings>, where = at) => (await fetch(`${where}/search?${query}`, { method: 'POST', body: JSON.stringify({ settings: { ...DEFAULTS, ...change } }) })).json() as Promise<any>;
const names = ({ hits, error }: any): string[] => { assert.equal(error, undefined); return hits.map((h: any) => h.record.file); };

test('the normal settings find what the library finds', async () => {
  const server = new Speir(speir.address, { password: 'secret' });
  const index = server.index<any>('files-example');
  await server.request('POST', '/files-example/_forcemerge?max_num_segments=1'); // Or it happens between two searches, and changes the scores.
  for (const text of ['slates', 'plan', 'quetzl', 'zelda quil', 'q', 'about & quetzal', 'yorick@example.com', 'eml', '&']) {
    const { hits, total } = await index.search({ text, fields: ['title^3', 'name^3', 'file^3', 'from.name^2', 'from.email', 'to.name', 'attachments.name', 'text'], asYouType: true, size: 100 });
    const ours = await search(new URLSearchParams({ q: text }).toString());
    assert.deepEqual([ours.total, ours.hits.map((h: any) => [h.id, h.score])], [total, hits.map((h) => [h.id, h.score])], text);
    assert.deepEqual((await trying(new URLSearchParams({ q: text }).toString(), {})).hits, ours.hits, text);
  }
});

/** Of the files these tests add. Others can have words that are spelled nearly the same. */
const three = (answer: any) => names(answer).filter((name) => ['gnomon.txt', 'sundial.txt', 'garden.txt'].includes(name));

test('settings change what is found, and what comes first', async () => {
  const day = (year: number) => String(Date.UTC(year, 0, 1));
  await add({ name: 'gnomon.txt', date: day(2005) }, 'a part of a sundial');
  await add({ name: 'sundial.txt', date: day(2006) }, 'it has a gnomon, and a gnomon needs sun');
  await add({ name: 'garden.txt', date: String(Date.now()) }, 'one gnomon next to the big old pear tree');
  assert.deepEqual(three(await trying('q=gnomon', {})), ['gnomon.txt', 'sundial.txt', 'garden.txt']);

  // Weights: with 0, words aren't looked for there.
  const weights = (change: object) => ({ weights: { ...DEFAULTS.weights, ...change } });
  assert.deepEqual(three(await trying('q=gnomon', weights({ name: 0, file: 0, title: 0 }))).sort(), ['garden.txt', 'sundial.txt']);
  assert.deepEqual(three(await trying('q=gnomon', weights({ text: 0 }))), ['gnomon.txt']);
  assert.equal(three(await trying('q=gnomon', weights({ text: 10, name: 0.1, file: 0.1 })))[2], 'gnomon.txt');

  // Newer files first, but only among those that fit.
  assert.deepEqual(three(await trying('q=gnomon', { newer: 'lot', ...weights({ name: 0, file: 0 }) })), ['garden.txt', 'sundial.txt']);
  assert.deepEqual(three(await trying('q=gnomon', { newer: 'off', ...weights({ name: 0, file: 0 }) })), ['sundial.txt', 'garden.txt']);

  assert.deepEqual([three(await trying('q=gnomoon', {})).length, three(await trying('q=gnomoon', { typos: false })).length], [3, 0]);
  assert.deepEqual([three(await trying('q=gnomon+pear', {})), three(await trying('q=gnomon+pear', { match: 'any' })).length], [['garden.txt'], 3]);
  assert.equal(three(await trying('q=gnomon+pear', { match: 'any', ...weights({ name: 0, file: 0 }) }))[0], 'garden.txt'); // The one with both.
});

test('words that mean the same find each other, at once', async () => {
  const synonyms = [['zygoxal', 'gnomon'], ['fruit', 'big old pear'], ['needle', 'pin', 'gnomon']];
  assert.deepEqual(three(await trying('q=zygoxal', {})), []);
  assert.deepEqual(three(await trying('q=zygoxal', { synonyms })).sort(), ['garden.txt', 'gnomon.txt', 'sundial.txt']);
  assert.equal(three(await trying('q=Zygoxal,', { synonyms })).length, 3); // However it's written.
  assert.equal(three(await trying('q=pin', { synonyms })).length, 3);
  assert.deepEqual(three(await trying('q=fruit', { synonyms })), ['garden.txt']); // Several words, in this order.
  assert.deepEqual(three(await trying('q=fruit', { synonyms: [['fruit', 'old big pear']] })), []);
  assert.deepEqual(three(await trying('q=big+old+pear+zygoxal', { synonyms })), ['garden.txt']);
  assert.deepEqual(three(await trying('q=fruit+sundial', { synonyms })), []); // It still needs both.
  assert.equal(three(await trying('q=fruit+sundial', { synonyms, match: 'any' })).length, 3);
  // Typos are only forgiven in what somebody typed.
  assert.deepEqual([three(await trying('q=zygoxl', { synonyms: [['zygoxl', 'gnomom']] })), three(await trying('q=gnomom', {})).length], [[], 3]);
  // One line for each word would be hundreds of searches in one.
  const many = Array.from({ length: 10 }, (_, i) => Array.from({ length: 10 }, (_, k) => `w${i}x${k}`));
  assert.match((await trying(`q=${many.map((m) => m[0]).join('+')}`, { synonyms: many })).error, /too many synonyms/);
});

test('settings say which facets there are, in which order', async () => {
  const facets = [{ name: 'year' as const, values: 3 }, { name: 'type' as const, values: 12 }];
  for (const query of ['q=', 'q=gnomon', 'q=&year=2005', 'q=gnomon&size=small']) assert.deepEqual((await trying(query, { facets })).facets.map((f: any) => [f.name, f.label, f.several, f.values.length > 0]), [['year', 'Year', 3, true], ['type', 'Type', 12, true]], query);
  assert.deepEqual((await search('q=')).facets.map((f: any) => f.name), ['project', 'type', 'language', 'has', 'year', 'size', 'person']); // Nobody else got those.
  assert.deepEqual((await search('q=gnomon&alone')).facets, []);
  assert.equal((await trying('q=gnomon&type=pdf', { facets: [] })).total, 0); // What's picked still counts.
});

test('settings that nobody can make are refused', async () => {
  const w = DEFAULTS.weights;
  for (const [change, why] of [
    [{ other: 1 }, /can't have "other"/], [{ newer: 'very' }, /one of off, little, lot/], [{ typos: 'yes' }, /true or false/], [{ match: undefined }, /must have "match"/],
    [{ weights: { ...w, text: 11 } }, /0 to 10/], [{ weights: { ...w, text: '1' } }, /0 to 10/], [{ weights: { ...w, 'text^9': 1 } }, /can't have/], [{ weights: Object.fromEntries(Object.keys(w).map((k) => [k, 0])) }, /more than 0/], [{ weights: [] }, /an object/],
    [{ facets: [{ name: 'constructor', values: 3 }] }, /one of project, type/], [{ facets: [{ name: 'type', values: 21 }] }, /1 to 20/], [{ facets: [{ name: 'type', values: 3 }, { name: 'type', values: 3 }] }, /only be there once/], [{ facets: 'type' }, /a list/],
    [{ synonyms: [['alone']] }, /"alone" is alone/], [{ synonyms: [['Same', 'same ']] }, /at least two/], [{ synonyms: [['a', '&']] }, /a letter or a number/], [{ synonyms: [['a', 'x'.repeat(61)]] }, /too long/], [{ synonyms: [['a', 3]] }, /must be text/], [{ synonyms: Array(201).fill(['a', 'b']) }, /200/],
  ] as [any, RegExp][]) assert.match((await trying('q=x', change)).error, why);
  for (const [body, why] of [['', /isn't JSON/], ['null', /an object/], ['{"settings":[]}', /an object/], [`{"settings":"${'x'.repeat(300_000)}"}`, /too much/]] as const) {
    const answer = await fetch(`${at}/search?q=x`, { method: 'POST', body });
    assert.deepEqual([answer.status, why.test(((await answer.json()) as any).error)], [400, true], body.slice(0, 30));
  }
});

test('a request that is refused for its length does not hold up the next one', { timeout: 20_000 }, async () => {
  const connection = connect(Number(new URL(at).port), '127.0.0.1').setEncoding('utf8');
  let got = '';
  const until = async (what: RegExp) => { while (!what.test(got)) got += (await once(connection, 'data', { signal: AbortSignal.timeout(3000) }))[0]; };
  connection.write(`POST /search?q=x HTTP/1.1\r\nhost: x\r\ncontent-length: 900000\r\n\r\n${'x'.repeat(900_000)}`);
  await until(/That's too much/);
  connection.write('GET /settings HTTP/1.1\r\nhost: x\r\n\r\n');
  await until(/"canSave"/);
  connection.destroy();
});

test('settings are saved for everybody by whoever has the password', async () => {
  const env = { INDEX: 'files-settings-test', ORIGINALS: join(dir, 'other') };
  const open = async (where: string) => (await fetch(`${where}/settings`)).json() as Promise<any>;
  const save = async (where: string, password: string | undefined, version: number, change: Partial<Settings>, headers = {}) => { const answer = await fetch(`${where}/settings`, { method: 'POST', headers, body: JSON.stringify({ password, version, settings: { ...DEFAULTS, ...change } }) }); return [answer.status, ((await answer.json()) as any).error] as const; };

  // Without a password nobody can, and trying works anyway, also when nobody can add files.
  const shown = await start('app.ts', { ...env, READ_ONLY: '1' });
  assert.deepEqual(await open(shown), { settings: DEFAULTS, defaults: DEFAULTS, version: 0, versions: [], canSave: false, facets: { project: 'Project', type: 'Type', language: 'Language', has: 'Has', year: 'Year', size: 'Size', person: 'Person' } });
  assert.deepEqual(await save(shown, undefined, 0, { newer: 'lot' }), [400, 'Settings can\'t be saved here']);
  assert.deepEqual(names(await trying('q=gnomon', {}, shown)), []);

  const one = await start('app.ts', { ...env, READ_ONLY: '1', SETTINGS_PASSWORD: 'correct horse' });
  const two = await start('app.ts', { ...env, SETTINGS_PASSWORD: 'correct horse' });
  assert.equal((await open(one)).canSave, true);
  assert.equal((await save(one, 'correct horse', 0, { newer: 'lot' }, { 'sec-fetch-site': 'cross-site' }))[0], 403);
  assert.deepEqual(await save(one, 'correct horse', 0, { newer: 'lot' }), [200, undefined]);
  assert.match((await save(one, 'correct horse', 0, { newer: 'off' }))[1]!, /Somebody else saved/);
  assert.match((await save(two, 'correct horse', 0, { newer: 'off' }))[1]!, /Somebody else saved/); // The other copy didn't know yet, and does now.
  assert.equal((await open(two)).settings.newer, 'lot');
  assert.match((await save(one, 'correct horse', 1, { weights: {} as any }))[1]!, /must have/);
  for (let i = 1; i < 14; i++) assert.deepEqual(await save(one, 'correct horse', i, { synonyms: [[`word ${i}`, 'other']] }), [200, undefined]);

  // They're there after a start, with the ten before them.
  const again = await open(await start('app.ts', { ...env, SETTINGS_PASSWORD: 'correct horse' }));
  assert.deepEqual([again.version, again.versions.map((v: any) => v.version), again.settings.synonyms], [14, [14, 13, 12, 11, 10, 9, 8, 7, 6, 5, 4], [['word 13', 'other']]]);
  assert.equal(await new Speir(speir.address, { password: 'secret' }).index('files-settings-test-settings').count(), 11);

  // Nobody can guess for long, and then the right one has to wait too.
  for (let i = 0; i < 10; i++) assert.deepEqual(await save(one, i % 2 ? 'wrong' : undefined, 14, {}), [400, 'That isn\'t the password']);
  assert.match((await save(one, 'correct horse', 14, {}))[1]!, /too many wrong passwords/);
});

test('the page asks for its scripts by their version', async () => {
  const page = await (await get('/')).text();
  for (const name of ['viewer', 'explain', 'settings']) {
    const [address] = page.match(new RegExp(`/${name}\\.js\\?v=[0-9a-f]{12}`)) ?? [];
    assert.ok(address, name);
    assert.equal(await (await get(address)).text(), readFileSync(join(import.meta.dirname, `${name}.js`), 'utf8'));
  }
});

test('addresses that aren\'t files', async () => {
  for (const path of ['/files/..%2f..%2fapp.ts/original', '/files/x', '/nope', `/files/${'0'.repeat(32)}/original`, '/files/notes.txt']) assert.equal((await get(path)).status, 404, path);
});
