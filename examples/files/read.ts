// What a file is, and a page to show it with.
import { fileTypeFromBuffer } from 'file-type';
import { readCalendar, readContacts } from './cards.ts';
import { readEmail } from './email.ts';
import { endingOf, type Format, formatOf, type Kind } from './kinds.ts';
import { readDocument, readPdf, readWorkbook } from './office.ts';
import { type Mail, readMessage } from './outlook.ts';
import { readPicture } from './pictures.ts';
import { decode, readJson, readMarkdown, readTable, readWebPage } from './text.ts';

/** What a reader finds in a file. Mail also has `from`, `to`, `cc` and `attachments`. */
export interface Page extends Partial<Mail> {
  /** What to search. */
  text: string;
  /** Safe to show, in a frame that runs nothing. Without it, the page is the text. */
  html?: string;
  /** Something the reader of the page should know. */
  note?: string;
}

/** What's saved of a file, besides its name and size. */
export interface Preview extends Page {
  kind: Kind;
  /** The page made here, the file itself, the PDF that LibreOffice makes of it, or nothing. */
  show: 'page' | 'file' | 'pdf' | 'none';
  /** There can be a PDF of it. */
  exact?: true;
}

/** The most text that's saved of one file, in characters: about 2,000 pages. */
const TEXT = 5_000_000;
/** The largest page, with its pictures. Speir takes 100 MB for everything that's saved at a time. */
const HTML = 20_000_000;

const OLD: Partial<Record<Kind, string>> = { document: 'doc', slides: 'ppt', sheet: 'xls' };

/**
 * The name a file should have had. Links often end in a number, old Office files get the names of new ones and the other
 * way around, and many programs save a web page as .xls.
 */
export async function nameFor(name: string, file: Buffer): Promise<string> {
  const start = file.toString('latin1', 0, 512);
  const format = formatOf(name);
  const isOld = start.startsWith('\xd0\xcf\x11\xe0');
  let is = start.startsWith('%PDF-') ? 'pdf' : start.startsWith('{\\rtf') ? 'rtf' : undefined;
  // A new file with a password is packed in an old one.
  if (isOld && format?.by === 'us' && !file.includes(Buffer.from('EncryptedPackage', 'utf16le'))) is = OLD[format.kind];
  if (format?.by === 'libreoffice' && OLD[format.kind] && /^\W*<(!doctype html|html|head|meta|table)\b/i.test(start)) is = 'html';
  if (!is && (!format || (start.startsWith('PK') && /^(doc|dot|xls|xlt|ppt|pps|pot)$/.test(endingOf(name))))) {
    const found = (await fileTypeFromBuffer(file).catch(() => undefined))?.ext;
    if (found && formatOf(`x.${found}`)) is = found;
  }
  return is && is !== endingOf(name) ? `${name}.${is}` : name;
}

export async function read(name: string, file: Buffer): Promise<Preview> {
  const format = formatOf(name);
  const page = await pageOf(name, file, format);
  if (!page) return { kind: format?.kind ?? 'other', show: format?.by === 'browser' ? 'file' : 'none', text: '' };
  if (page.html && page.html.length > HTML) Object.assign(page, { html: undefined, note: 'It\'s too large to show with its formatting' });
  const text = page.text.replace(/\r\n?/g, '\n').replace(/^\n+/, '').trimEnd();
  return {
    kind: format?.kind ?? 'text',
    show: format?.by === 'browser' ? 'file' : 'page',
    ...(format?.exact && { exact: true }),
    ...page,
    text: text.slice(0, TEXT),
    ...(text.length > TEXT && { note: `${page.note ? `${page.note.split('.')[0]}, and only` : 'Only'} the first ${TEXT.toLocaleString('en')} characters are searched` }),
  };
}

async function pageOf(name: string, file: Buffer, format: Format | undefined): Promise<Page | undefined> {
  const ending = endingOf(name);
  if (ending === 'msg') return readMessage(file);
  if (ending === 'eml') return readEmail(file);
  if (ending === 'pdf') return readPdf(file);
  if (ending === 'html' || ending === 'htm' || ending === 'xhtml') return readWebPage(file);
  if (format?.by === 'us' && format.kind === 'picture') return readPicture(file);
  if (format?.by === 'us' && format.kind === 'sheet' && format.exact) return readWorkbook(file);
  if (format?.by === 'us' && (format.exact || ending === 'epub')) return readDocument(file);
  if (format && format.by !== 'us') return undefined;

  const text = decode(file);
  if (text === undefined) {
    if (format) throw new Error('It isn\'t text');
    return undefined;
  }
  switch (ending) {
    case 'csv': case 'tsv': return readTable(text);
    case 'md': case 'markdown': return readMarkdown(text);
    case 'json': return readJson(text);
    case 'ics': return readCalendar(text);
    case 'vcf': return readContacts(text);
    default: return { text };
  }
}
