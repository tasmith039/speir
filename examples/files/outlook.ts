// What's in an Outlook .msg file: who, when, the words to search, and HTML that's safe to show in a browser.
import { decompressRTF } from '@kenjiuno/decompressrtf';
import MsgReaderModule, { type FieldsData } from '@kenjiuno/msgreader';
import iconv from 'iconv-lite';
import { deEncapsulateSync } from 'rtf-stream-parser';
import { clean, words } from './safe.ts';

export interface Person { name: string; email?: string }
export interface Mail {
  /** The subject. */
  title: string;
  from?: Person;
  to: Person[];
  cc: Person[];
  /**
   * The addresses of everyone it was sent from or to, in lower case. For filters, and for keys that only see someone's
   * own mail. Without the ones in Bcc, because everyone who may see the message sees this too.
   */
  people: string[];
  /** When it was sent. */
  date?: string;
  text: string;
  /** Missing when the message was written as plain text, or with formatting only Outlook can show. */
  html?: string;
  attachments: { name: string; size: number }[];
}

const MsgReader = MsgReaderModule.default;

export function readMessage(file: Buffer): Mail {
  if (!file.subarray(0, 8).equals(Buffer.from('d0cf11e0a1b11ae1', 'hex'))) throw new Error('That isn\'t an Outlook .msg file');
  let reader = open(file);
  let m = reader.getFileData();
  if (m.error) throw new Error(`That isn't an Outlook message: ${m.error}`);
  // Messages from before Unicode have their text in the code page of the computer that wrote them.
  const encoding = `cp${m.messageCodepage ?? (m.internetCodepage && JAPANESE.includes(m.internetCodepage) ? 932 : 1252)}`;
  if (encoding !== 'cp1252' && encoding !== 'cp65001' && iconv.encodingExists(encoding)) {
    reader = open(file, encoding);
    m = reader.getFileData();
  }

  const people = (type: string) => (m.recipients ?? []).filter((r) => (r.recipType ?? 'to') === type).map((r) => person(r.name, r.smtpAddress, r.email));
  const from = person(m.senderName, m.senderSmtpAddress, m.senderEmail, m.sentRepresentingSmtpAddress, m.creatorSMTPAddress, /^from:.*?([^\s<>"]+@[^\s<>"]+)/im.exec(m.headers ?? '')?.[1]);
  const [to, cc] = [people('to'), people('cc')];
  const sent = [m.clientSubmitTime, m.messageDeliveryTime, /^date:\s*(.+)$/im.exec(m.headers ?? '')?.[1]].map((d) => new Date(d ?? NaN)).find((d) => !Number.isNaN(d.getTime()));

  const original = htmlOf(m);
  const shown = new Set<FieldsData>();
  const html = original && clean(original, (id) => {
    const a = m.attachments?.find((a) => a.pidContentId?.replace(/^<|>$/g, '') === id);
    const data = a && inline(reader, a);
    if (data) shown.add(a);
    return data;
  });
  return {
    title: m.subject ?? '',
    ...(from.name && { from }), to, cc,
    people: addresses(from, ...to, ...cc),
    ...(sent && { date: sent.toISOString() }),
    text: tidy(m.body?.trim() ? m.body : original ? words(original) : ''),
    ...(html && { html }),
    attachments: (m.attachments ?? []).filter((a) => !shown.has(a)).map((a) => ({ name: a.name ?? a.fileName ?? a.fileNameShort ?? 'unnamed', size: a.contentLength ?? 0 })),
  };
}

export const tidy = (text: string) => text.replace(/\r\n?/g, '\n').trim();
export const addresses = (...people: Person[]) => [...new Set(people.flatMap((p) => p.email?.toLowerCase() ?? []))];

const JAPANESE = [932, 50220, 50221, 50222, 51932];

function open(file: Buffer, ansiEncoding?: string) {
  const reader = new MsgReader(file.buffer.slice(file.byteOffset, file.byteOffset + file.byteLength) as ArrayBuffer);
  if (ansiEncoding) reader.parserConfig = { ansiEncoding };
  return reader;
}

/** Inside a company, Exchange puts its own kind of address where the email address should be. */
function person(name: string | undefined, ...from: (string | undefined)[]): Person {
  const email = from.find((a) => a && /^[^\s@]+@[^\s@]+$/.test(a));
  return { name: name || email || '', ...(email && { email }) };
}

/** Outlook keeps HTML as text, as bytes, or, most often, packed inside RTF. */
function htmlOf(m: FieldsData): string | undefined {
  if (m.bodyHtml) return m.bodyHtml;
  if (m.html?.length) {
    const encoding = `cp${m.internetCodepage ?? 65001}`;
    return iconv.decode(Buffer.from(m.html), m.internetCodepage !== 65001 && iconv.encodingExists(encoding) ? encoding : 'utf8');
  }
  if (!m.compressedRtf?.length) return undefined;
  try {
    const packed = Buffer.from(m.compressedRtf);
    // It starts with its size, and decompressRTF believes it: a damaged file could keep it busy for minutes.
    if (packed.readUInt32LE(0) + 4 > packed.length) return undefined;
    const rtf = Buffer.from(decompressRTF(Array.from(packed)));
    const { mode, text } = deEncapsulateSync(rtf, { decode: iconv.decode, mode: 'either', warn: () => {} });
    return mode === 'html' ? String(text) : undefined;
  } catch { return undefined; } // Written as RTF, so there's no HTML in it. The text is still there.
}

/** The largest picture in a message that's shown in it. */
export const LARGEST = 1 << 20;

/** Pictures in the message itself. Not SVG, which can contain more than a picture. */
function inline(reader: InstanceType<typeof MsgReader>, a: FieldsData): string | undefined {
  const name = (a.fileName ?? a.fileNameShort ?? '').toLowerCase();
  const type = /\.(png|gif|webp|bmp)$/.exec(name)?.[1] ?? (/\.jpe?g$/.test(name) ? 'jpeg' : /^image\/(png|gif|webp|bmp|jpeg)$/.exec(a.attachMimeTag ?? '')?.[1]);
  if (!type || (a.contentLength ?? 0) > LARGEST) return undefined;
  return `data:image/${type};base64,${Buffer.from(reader.getAttachment(a).content).toString('base64')}`;
}
