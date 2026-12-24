// What's in an Outlook .msg file: who, when, the words to search, and HTML that's safe to show in a browser.
import { decompressRTF } from '@kenjiuno/decompressrtf';
import MsgReaderModule, { type FieldsData } from '@kenjiuno/msgreader';
import { Parser } from 'htmlparser2';
import iconv from 'iconv-lite';
import { deEncapsulateSync } from 'rtf-stream-parser';
import sanitize from 'sanitize-html';

export interface Person { name: string; email?: string }
export interface Mail {
  subject: string;
  from?: Person;
  to: Person[];
  cc: Person[];
  /**
   * The addresses of everyone it was sent from or to, in lower case. For filters, and for keys that only see someone's
   * own mail. Without the ones in Bcc, because everyone who may see the message sees this too.
   */
  people: string[];
  sent?: string;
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
    subject: m.subject ?? '',
    ...(from.name && { from }), to, cc,
    people: [...new Set([from, ...to, ...cc].flatMap((p) => p.email?.toLowerCase() ?? []))],
    ...(sent && { sent: sent.toISOString() }),
    text: (m.body?.trim() ? m.body : original ? words(original) : '').replace(/\r\n?/g, '\n').trim(),
    ...(html && { html }),
    attachments: (m.attachments ?? []).filter((a) => !shown.has(a)).map((a) => ({ name: a.name ?? a.fileName ?? a.fileNameShort ?? 'unnamed', size: a.contentLength ?? 0 })),
  };
}

const JAPANESE = [932, 50220, 50221, 50222, 51932];

function open(file: Buffer, ansiEncoding?: string) {
  const reader = new MsgReader(file.buffer.slice(file.byteOffset, file.byteOffset + file.byteLength) as ArrayBuffer);
  if (ansiEncoding) reader.parserConfig = { ansiEncoding };
  return reader;
}

/** Inside a company, Exchange puts its own kind of address where the email address should be. */
function person(name: string | undefined, ...addresses: (string | undefined)[]): Person {
  const email = addresses.find((a) => a && /^[^\s@]+@[^\s@]+$/.test(a));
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

/** Pictures in the message itself, up to 1 MB each. Not SVG, which can contain more than a picture. */
function inline(reader: InstanceType<typeof MsgReader>, a: FieldsData): string | undefined {
  const name = (a.fileName ?? a.fileNameShort ?? '').toLowerCase();
  const type = /\.(png|gif|webp|bmp)$/.exec(name)?.[1] ?? (/\.jpe?g$/.test(name) ? 'jpeg' : /^image\/(png|gif|webp|bmp|jpeg)$/.exec(a.attachMimeTag ?? '')?.[1]);
  if (!type || (a.contentLength ?? 0) > 1 << 20) return undefined;
  return `data:image/${type};base64,${Buffer.from(reader.getAttachment(a).content).toString('base64')}`;
}

/**
 * Only what's needed to look right: no scripts, forms, frames or event handlers. Pictures and styles can still point to
 * the internet, and loading those tells the sender that the message was read. The page that shows it has to block that:
 * see `show` in app.ts.
 */
function clean(html: string, picture: (id: string) => string | undefined): string {
  return sanitize(html, {
    allowedTags: ['a', 'b', 'big', 'blockquote', 'br', 'caption', 'center', 'code', 'col', 'colgroup', 'dd', 'del', 'div', 'dl', 'dt', 'em', 'font', 'h1', 'h2', 'h3', 'h4', 'h5', 'h6', 'hr', 'i', 'img', 'ins', 'li', 'ol', 'p', 'pre', 's', 'small', 'span', 'strike', 'strong', 'style', 'sub', 'sup', 'table', 'tbody', 'td', 'tfoot', 'th', 'thead', 'tr', 'tt', 'u', 'ul'],
    allowVulnerableTags: true, // For <style>, which Outlook puts the fonts and margins in.
    allowedAttributes: { '*': ['align', 'bgcolor', 'border', 'cellpadding', 'cellspacing', 'class', 'color', 'colspan', 'dir', 'face', 'height', 'lang', 'nowrap', 'rowspan', 'size', 'start', 'style', 'title', 'type', 'valign', 'width'], a: ['href', 'target', 'rel'], img: ['src', 'alt'] },
    parseStyleAttributes: false,
    allowedSchemes: ['http', 'https', 'mailto', 'tel'],
    allowedSchemesByTag: { img: ['data', 'http', 'https'] },
    nonTextTags: ['script', 'title', 'textarea', 'option', 'noscript', 'xml'],
    transformTags: {
      a: (tagName, attribs) => ({ tagName, attribs: { ...attribs, target: '_blank', rel: 'noopener noreferrer' } }),
      img: (tagName, { src = '', ...attribs }) => {
        const found = /^(https?:|data:image\/(png|gif|webp|bmp|jpeg);)/i.test(src) ? src : picture(src.replace(/^cid:/i, ''));
        return { tagName, attribs: { ...attribs, ...(found && { src: found }) } };
      },
    },
  }).trim();
}

/** The words of an HTML message, for the few that come without a plain text version. */
function words(html: string): string {
  let text = '';
  let hidden = 0;
  const isHidden = (tag: string) => ['style', 'script', 'title', 'head'].includes(tag);
  const parser = new Parser({
    onopentag: (tag) => { if (isHidden(tag)) hidden++; else if (tag === 'br') text += '\n'; },
    ontext: (t) => { if (!hidden) text += t.replace(/\s+/g, ' '); },
    onclosetag: (tag) => { if (isHidden(tag)) hidden--; else if (/^(p|div|tr|li|h\d|table|blockquote)$/.test(tag)) text += '\n'; else if (tag === 'td' || tag === 'th') text += ' '; },
  });
  parser.end(html);
  return text.replace(/[^\S\n]+/g, ' ').replace(/ ?\n ?/g, '\n').replace(/\n{3,}/g, '\n\n');
}
