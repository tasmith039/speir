// A small web app: drop Outlook files on it, search them, and read them. Everything it does with Speir is in here.
//
//     node app.ts                  then open http://localhost:3000
//     node app.ts ~/old-mail       first saves every .msg file in a folder
//     node app.ts links.txt        first saves the .msg files behind these links, one on each line
import { createHash } from 'node:crypto';
import { readdir, readFile, stat } from 'node:fs/promises';
import { createServer, type IncomingMessage, type ServerResponse } from 'node:http';
import { basename, join } from 'node:path';
import { BulkError, Speir, SpeirError } from '../../node/src/index.ts'; // In your own app: from 'speir'
import type { Mail } from './outlook.ts';

type Upload = { file: string; data: string } | { link: string };
type Saved = Mail & { file?: string; link?: string };

const speir = new Speir(process.env.SPEIR_URL, { password: process.env.SPEIR_PASSWORD });

// What goes in is a file or a link to one, and the processor makes it a message. The HTML isn't in this list, so it's kept but not searched.
const mails = speir.index<Saved, Upload>('outlook-example', {
  subject: 'text', text: 'text', sent: 'date', people: 'keyword',
  from: { properties: { name: 'text', email: 'keyword' } },
  to: { properties: { name: 'text', email: 'keyword' } },
  attachments: { properties: { name: 'text' } },
}, { pipeline: 'outlook' });

/** The id comes from the file or the link, so the same one twice is still one message, and saving a link again updates it. */
const idOf = (u: Upload) => createHash('sha256').update('link' in u ? u.link : u.data).digest('hex').slice(0, 32);

async function* messagesIn(folder: string): AsyncGenerator<Upload> {
  if ((await stat(folder)).isFile()) {
    for (const link of (await readFile(folder, 'utf8')).split('\n')) if (link.trim()) yield { link: link.trim() };
    return;
  }
  for (const f of await readdir(folder, { recursive: true, withFileTypes: true })) {
    if (!f.isFile() || !/\.msg$/i.test(f.name)) continue;
    yield { file: f.name, data: await readFile(join(f.parentPath, f.name), 'base64') };
  }
}

/**
 * One message, for the frame on the page. The browser runs nothing in it and loads nothing for it: pictures from the
 * internet would tell the sender that it was read, so those wait until someone asks for them.
 */
function show(response: ServerResponse, mail: Pick<Mail, 'html' | 'text'>, pictures: boolean) {
  const escaped = mail.text.replace(/&/g, '&amp;').replace(/</g, '&lt;');
  response.writeHead(200, {
    'content-type': 'text/html; charset=utf-8',
    'content-security-policy': `sandbox allow-popups allow-popups-to-escape-sandbox; default-src 'none'; style-src 'unsafe-inline'; img-src data:${pictures ? ' https: http:' : ''}`,
    'referrer-policy': 'no-referrer',
  });
  response.end(`<!doctype html><meta charset="utf-8"><style>body { font: 15px/1.5 system-ui, sans-serif; color: #1a1a1a; background: #fff; margin: 16px; overflow-wrap: anywhere } pre { font: inherit; white-space: pre-wrap }</style>${mail.html ?? `<pre>${escaped}</pre>`}`);
}

async function answer(request: IncomingMessage, response: ServerResponse) {
  const url = new URL(request.url!, 'http://localhost');
  const json = (status: number, body: object) => response.writeHead(status, { 'content-type': 'application/json' }).end(JSON.stringify(body));

  if (request.method === 'GET' && url.pathname === '/') {
    response.writeHead(200, { 'content-type': 'text/html; charset=utf-8' }).end(await readFile(join(import.meta.dirname, 'page.html')));
  } else if (request.method === 'GET' && url.pathname === '/search') {
    const text = url.searchParams.get('q')?.trim();
    const page = await mails.search({
      ...(text ? { text, fields: ['subject^3', 'from.name^2', 'from.email', 'to.name', 'attachments.name', 'text'], asYouType: true } : { sort: '-sent' }),
      select: ['subject', 'from', 'to', 'sent', 'attachments', 'link'], // Not the HTML and the text of every result.
      size: 50,
    });
    json(200, { total: page.total, hits: page.hits });
  } else if (request.method === 'GET' && url.pathname.startsWith('/messages/')) {
    const mail = await mails.get(decodeURIComponent(url.pathname.slice('/messages/'.length)));
    if (mail) show(response, mail, url.searchParams.has('pictures'));
    else json(404, { error: 'There is no such message' });
  } else if (request.method === 'POST' && url.pathname === '/messages') {
    // Another website open in the same browser could send files here too.
    if (!['same-origin', undefined].includes(request.headers['sec-fetch-site'] as string | undefined)) return json(403, { error: 'Not from here' });
    const parts: Buffer[] = [];
    for await (const part of request) parts.push(part);
    const link = url.searchParams.get('link');
    const upload: Upload = link ? { link } : { file: basename(url.searchParams.get('file') ?? 'message.msg'), data: Buffer.concat(parts).toString('base64') };
    const id = idOf(upload);
    await mails.put(id, upload, { refresh: true });
    json(201, { id });
  } else json(404, { error: 'There is nothing here' });
}

await speir.ready();
if (process.argv[2]) {
  const started = Date.now();
  const saved = await mails.putMany(messagesIn(process.argv[2]), { id: idOf, refresh: true }).catch((e) => {
    if (!(e instanceof BulkError)) throw e;
    for (const { record, error } of e.failed as { record: any; error: Error }[]) console.log(`Not saved: ${record.link ?? record.file}: ${error instanceof SpeirError ? error.reason : error.message}`);
    return e.saved;
  });
  console.log(`Saved ${saved} messages in ${((Date.now() - started) / 1000).toFixed(1)} seconds`);
}
const port = Number(process.env.PORT ?? 3000);
createServer((request, response) => {
  answer(request, response).catch((e) => {
    const refused = e instanceof SpeirError && e.status < 500;
    if (!refused) console.error(e);
    if (!response.headersSent) response.writeHead(refused ? 400 : 500, { 'content-type': 'application/json' });
    response.end(JSON.stringify({ error: e instanceof SpeirError ? e.reason : 'Something went wrong. The log has the details' }));
  });
}).listen(port, process.env.HOST ?? '127.0.0.1', () => console.log(`Open http://localhost:${port}`));
