// The processor: Speir sends it files, or links to them, and saves the page it makes of each one. Start it, then start
// Speir with SPEIR_PROCESSORS=files=http://localhost:8080/
import { type Linked, links, processor } from '../../node/src/processor.ts'; // In your own app: from '@sneakykiwi/speir/processor'
import { canConvert, toPdf } from './convert.ts';
import { toDxf } from './dwg.ts';
import { endingFor, endingOf, formatOf } from './kinds.ts';
import { languageOf } from './language.ts';
import { nameFor, type Preview } from './read.ts';
import { lookInWorker, openInWorker, readInWorker, Unreadable } from './workers.ts';

const { PORT = '8080', HOST = '127.0.0.1', LINKS = '{}' } = process.env;

// The folders it may open links in, each with the headers to send there:
// LINKS='{"https://files.example.com/": {"authorization": "Bearer …"}}'
const open = links(JSON.parse(LINKS));

/** What to save: `file` is its name, `data` what's in it, in base64. Or `link` is where it is. */
export interface Upload { file?: string; data?: string; link?: string; size?: number; date?: string; project?: string }

// The file itself isn't kept. Whatever else was sent with it is.
processor(async ({ data, ...rest }: Upload, { pipeline }) => {
  // The app asks for a PDF here too, so that nothing else has to reach LibreOffice.
  if (pipeline === 'pdf') return data === undefined ? { ready: await canConvert() } : { pdf: (await toPdf(rest.file!, Buffer.from(data, 'base64'))).toString('base64') };

  // And for what it shows of a drawing or a 3D file, which would be too much to save with the record.
  if (pipeline === 'look') {
    const { file, sheet = 0 } = rest as Upload & { sheet?: number };
    const content = Buffer.from(data ?? '', 'base64');
    const dxf = endingOf(file!) === 'dwg' ? await toDxf(content) : undefined;
    return { look: (await lookInWorker(dxf ? 'it.dxf' : file!, dxf ?? content, sheet)).toString('base64') };
  }

  // Or for what's in a file with a password, for whoever typed that. It's an answer to the app: Speir never gets to see it.
  if (pipeline === 'unlock') {
    const { file, password } = rest as Upload & { password: string };
    try { return await unlocked(file!, Buffer.from(data ?? '', 'base64'), password); } catch (e) {
      if (!(e instanceof Unreadable)) throw e;
      return { problem: e.locked ? 'That isn\'t the password' : `It can't be shown, because ${e.message}` };
    }
  }

  let { file, size } = rest;
  let content: Buffer | undefined = data === undefined ? undefined : Buffer.from(data, 'base64');
  if (!content && rest.link) {
    try {
      const linked = await open(rest.link);
      file ??= nameOf(linked);
      // Many servers answer with a page to log in on, and say that all is well.
      if (linked.type === 'text/html' && !/^x?html?$/.test(endingOf(file))) throw new Error(`${rest.link} gave a web page, not a file. It may need a login`);
      content = linked.data;
    } catch (e) {
      if (!(e instanceof RangeError)) throw e;
      file ??= decodeURIComponent(new URL(rest.link).pathname.split('/').pop()!);
    }
  }
  if (!file) throw new Error('Send the name of the file in "file" and what\'s in it in "data", in base64, or where it is in "link"');
  // Sound, video and very large files come without what's in them.
  if (!content) return { ...rest, html: undefined, language: undefined, file, name: apart(file), ending: endingOf(file), ...card(file, ['picture', 'sound', 'video'].includes(formatOf(file)?.kind ?? '') ? undefined : 'it\'s too large') };
  file = await nameFor(file, content);
  const known = { ...rest, html: undefined, language: undefined, file, name: apart(file), ending: endingOf(file), size: size ?? content.length }; // HTML only comes from here, where it's cleaned.
  try {
    const found = await preview(file, content);
    return { ...known, ...found, language: languageOf(`${found.title ?? ''}\n${found.text}`) };
  } catch (e) {
    if (!(e instanceof Unreadable)) throw e;
    console.warn(`${file}: ${e.message}`, e.cause ?? '');
    return { ...known, ...card(file, e.message, e.locked) };
  }
}).listen(Number(PORT), HOST, () => console.log(`Reading files on port ${PORT}`));

async function preview(file: string, content: Buffer): Promise<Preview> {
  const format = formatOf(file);
  if (endingOf(file) === 'dwg') {
    let problem = 'LibreDWG isn\'t installed';
    try {
      const dxf = await toDxf(content);
      if (dxf) return await readInWorker('it.dxf', dxf);
    } catch (e) {
      if (!(e instanceof Unreadable)) throw e;
      problem = e.message;
    }
    const small = await readInWorker(file, content);
    return { ...small, note: `Only its name is searched${small.show === 'page' ? ', and this is the small picture that came with it' : ''}, because ${problem}` };
  }
  if (!format?.exact) return readInWorker(file, content);
  const { macros, only, ...inside } = await openOffice(file, content);
  if (format.by === 'us' && only) throw Unreadable.locked();
  try { return { ...(await previewOffice(inside.file, inside.content)), ...(macros && { macros }) }; } catch (e) {
    // LibreOffice doesn't say that this is why. It opens the ones with the password that Excel itself tries.
    if (!(e instanceof Unreadable) || !only) throw e;
    throw only === 'powerpoint' ? new Unreadable('it\'s protected with a password, and only PowerPoint can open one this old') : Unreadable.locked(undefined, e);
  }
}

/** An Office file without its password, and what it is then: many have the name of an older kind. */
async function openOffice(file: string, content: Buffer, password?: string) {
  const { data, macros, only } = await openInWorker(file, content, password);
  return { file: data ? await nameFor(file, data) : file, content: data ?? content, macros, only, opened: !!data };
}

async function unlocked(file: string, content: Buffer, password: string): Promise<{ html?: string; text?: string; kind?: Preview['kind']; pdf?: string; macros: boolean }> {
  const { only, macros, opened, ...inside } = await openOffice(file, content, password);
  if (!only && formatOf(inside.file)?.by !== 'libreoffice') return { ...(await readInWorker(inside.file, inside.content)), macros };
  if (!(await canConvert())) throw new Unreadable('LibreOffice isn\'t running');
  return { pdf: (await toPdf(inside.file, inside.content, opened ? undefined : password)).toString('base64'), macros };
}

async function previewOffice(file: string, content: Buffer): Promise<Preview> {
  const format = formatOf(file)!;
  if (format.by !== 'libreoffice') return readInWorker(file, content);
  if (!(await canConvert())) return { kind: format.kind, show: 'none', exact: true, text: '', note: 'Only its name is searched, because LibreOffice wasn\'t running when it was added' };
  const { title, text } = await readInWorker('it.pdf', await toPdf(file, content));
  return { kind: format.kind, show: 'pdf', exact: true, ...(title && { title }), text };
}

/** For a file that can't be read: it can still be found by its name, and a browser may still be able to show it. */
function card(file: string, problem?: string, locked = false): Preview {
  const format = formatOf(file);
  return { kind: format?.kind ?? 'other', show: format?.by === 'browser' ? 'file' : 'none', text: '', ...(locked && { locked, ...((format?.by === 'libreoffice' || /^o[dt]/.test(endingOf(file))) && { exact: true }) }), ...(problem && { note: `Only its name is searched, because ${problem}` }) };
}

/** To search, `Roof-plan_2026.docx` is one word. This makes it `Roof plan 2026 docx`. */
const apart = (file: string) => file.replace(/[^\p{L}\p{M}\p{N}]+|(?<=\p{Ll})(?=\p{Lu})/gu, ' ').trim();

const nameOf = ({ name, type }: Linked) => (formatOf(name) || !endingFor(type) ? name || 'unnamed' : `${name || 'unnamed'}.${endingFor(type)}`);
