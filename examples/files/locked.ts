// Files that need a password, and what else to know before opening an Office file: whether it has macros.
//
// How Office protects its files of today is in Microsoft's [MS-OFFCRYPTO]. The real file is in another one, encrypted
// with a key that's made from the password. LibreOffice opens the older ones: see convert.ts.
import { createDecipheriv, createHash } from 'node:crypto';
import CFB from 'cfb';
import { strFromU8, unzipSync } from 'fflate';
import { Parser } from 'htmlparser2';
import { unlockSlides } from './old-ppt.ts';

/** Also take the password off PowerPoint files from before 2007. See old-ppt.ts. */
const OLD_SLIDES = process.env.UNLOCK_OLD_PPT === '1';

/** The password isn't the right one. */
export class WrongPassword extends Error { readonly code = 'WRONG_PASSWORD'; }

const isOld = (file: Buffer) => file.toString('latin1', 0, 4) === '\xd0\xcf\x11\xe0';
const isZip = (file: Buffer) => file.toString('latin1', 0, 2) === 'PK';
const streamOf = (file: CFB.CFB$Container, name: string) => { const found = CFB.find(file, name)?.content; return found && Buffer.from(found as Uint8Array); };
const read = (file: Buffer) => { try { return CFB.read(file, { type: 'buffer' }); } catch { return undefined; } }; // Damaged: whoever reads it says so.

/** Whether it's a file of today, such as .xlsx, with a password. `unlock` opens these. */
const isLocked = (file: Buffer) => isOld(file) && file.includes(Buffer.from('EncryptedPackage', 'utf16le')) && !!CFB.find(read(file) ?? CFB.utils.cfb_new(), '/EncryptedPackage');

/** Whether it has macros: Visual Basic, the ones Excel had before that, or LibreOffice's Basic. Nothing here runs them. */
function hasMacros(file: Buffer): boolean {
  if (isZip(file)) {
    let found = false;
    // LibreOffice puts an empty library in most files.
    try { unzipSync(file, { filter: ({ name }) => { found ||= /(^|\/)vbaProject\.bin$|^xl\/macrosheets\/|^Basic\/[^/]+\/(?!script-lb\.xml$)[^/]+\.xml$/i.test(name); return false; } }); } catch { /* Damaged. */ }
    return found;
  }
  const old = isOld(file) ? read(file) : undefined;
  if (!old) return false;
  // PowerPoint keeps them among its slides, and says so in a record of this type and length: where they are, then 1 for yes.
  const slides = streamOf(old, '/PowerPoint Document');
  const says = slides?.indexOf(Buffer.from('020000040c000000', 'hex')) ?? -1;
  return old.FullPaths.some((path) => /\/(_VBA_PROJECT_CUR|_VBA_PROJECT)\/?$/i.test(path)) || (says >= 0 && slides!.readUInt32LE(says + 12) === 1);
}

/** Excel gives this one to files that can be opened by everyone but have a protected structure, and never asks for it. */
const EVERYONE = 'VelvetSweatshop';

/** The file that's in a file with a password. It takes a moment on purpose, so that guessing takes long. */
function unlock(file: Buffer, password: string): Buffer {
  const outer = read(file);
  const [info, data] = [outer && streamOf(outer, '/EncryptionInfo'), outer && streamOf(outer, '/EncryptedPackage')];
  if (!info || !data || data.length < 8) throw new Error('There is nothing in it to unlock');
  const [major, minor] = [info.readUInt16LE(0), info.readUInt16LE(2)];
  const open = major === 4 && minor === 4 ? agile(info.toString('utf8', 8), password) : minor === 2 && major >= 2 && major <= 4 ? standard(info, password) : undefined;
  if (!open) throw new Error(`It's protected in a way (${major}.${minor}) that isn't supported`);
  const size = Number(data.readBigUInt64LE(0));
  return open(data.subarray(8)).subarray(0, size);
}

const number = (n: number) => { const b = Buffer.alloc(4); b.writeUInt32LE(n); return b; };
const hash = (how: string, ...parts: Buffer[]) => { const h = createHash(how); for (const p of parts) h.update(p); return h.digest(); };
/** As long as asked for: cut off, or filled up. */
const sized = (b: Buffer, length: number, fill = 0x36) => (b.length >= length ? b.subarray(0, length) : Buffer.concat([b, Buffer.alloc(length - b.length, fill)]));
/** Hashes the password over and over. */
function slow(how: string, salt: Buffer, password: string, times: number): Buffer {
  let h = hash(how, salt, Buffer.from(password, 'utf16le'));
  for (let i = 0; i < times; i++) h = hash(how, number(i), h);
  return h;
}

/** Office 2010 and newer. */
function agile(xml: string, password: string): (data: Buffer) => Buffer {
  const found: Record<string, Record<string, string>> = {};
  const parser = new Parser({ onopentag: (tag, attributes) => { found[tag.replace(/^.*:/, '')] ??= attributes; } }, { xmlMode: true });
  parser.end(xml);
  const { keyData: whole, encryptedKey: key } = found;
  if (!whole || !key) throw new Error('It has no password, but another key');
  const settings = (a: Record<string, string>) => {
    const how = a.hashAlgorithm!.replace('-', '').toLowerCase();
    if (a.cipherAlgorithm !== 'AES' || a.cipherChaining !== 'ChainingModeCBC' || !/^(sha1|sha256|sha384|sha512|md5)$/.test(how)) throw new Error(`It's protected with ${a.cipherAlgorithm}, ${a.cipherChaining} and ${a.hashAlgorithm}, which isn't supported`);
    return { how, bits: Number(a.keyBits), block: Number(a.blockSize), salt: Buffer.from(a.saltValue!, 'base64') };
  };
  const decrypt = (bits: number, secret: Buffer, iv: Buffer, data: Buffer) => {
    const d = createDecipheriv(`aes-${bits as 256}-cbc`, secret, iv).setAutoPadding(false);
    return Buffer.concat([d.update(data.subarray(0, data.length & ~15)), d.final()]);
  };
  const k = settings(key), w = settings(whole);
  const base = slow(k.how, k.salt, password, Number(key.spinCount));
  const part = (purpose: string, value: string) => decrypt(k.bits, sized(hash(k.how, base, Buffer.from(purpose, 'hex')), k.bits / 8), sized(k.salt, k.block), Buffer.from(value, 'base64'));
  const check = hash(k.how, part('fea7d2763b4b9e79', key.encryptedVerifierHashInput!).subarray(0, k.salt.length));
  if (!check.equals(part('d7aa0f6d3061344e', key.encryptedVerifierHashValue!).subarray(0, check.length))) throw new WrongPassword();
  const secret = part('146e0be7abacd0d6', key.encryptedKeyValue!).subarray(0, w.bits / 8);
  return (data) => Buffer.concat(Array.from({ length: Math.ceil(data.length / 4096) }, (_, i) => decrypt(w.bits, secret, sized(hash(w.how, w.salt, number(i)), w.block), data.subarray(i * 4096, (i + 1) * 4096))));
}

/** Office 2007. */
function standard(info: Buffer, password: string): (data: Buffer) => Buffer {
  const start = 12 + info.readUInt32LE(8); // After the header, which says how long the key is.
  const bits = info.readUInt32LE(12 + 16) || 128;
  if (![128, 192, 256].includes(bits) || ![0x660e, 0x660f, 0x6610].includes(info.readUInt32LE(12 + 8))) throw new Error('It\'s protected in an old way that isn\'t supported');
  const salt = info.subarray(start + 4, start + 20);
  const base = hash('sha1', slow('sha1', salt, password, 50_000), number(0));
  const half = (fill: number) => hash('sha1', Buffer.from(Buffer.alloc(64, fill).map((b, i) => b ^ (base[i] ?? 0))));
  const secret = Buffer.concat([half(0x36), half(0x5c)]).subarray(0, bits / 8);
  const decrypt = (data: Buffer) => {
    const d = createDecipheriv(`aes-${bits as 256}-ecb`, secret, null).setAutoPadding(false);
    return Buffer.concat([d.update(data.subarray(0, data.length & ~15)), d.final()]);
  };
  const check = hash('sha1', decrypt(info.subarray(start + 20, start + 36)));
  if (!check.equals(decrypt(info.subarray(start + 40, start + 72)).subarray(0, 20))) throw new WrongPassword();
  return decrypt;
}

/** Whether it's a LibreOffice file with a password. LibreOffice opens these too. */
function isLockedOpenDocument(file: Buffer): boolean {
  if (!isZip(file)) return false;
  try {
    const { 'META-INF/manifest.xml': manifest } = unzipSync(file, { filter: ({ name, originalSize }) => name === 'META-INF/manifest.xml' && originalSize < 10_000_000 });
    return !!manifest && strFromU8(manifest).includes('encryption-data');
  } catch { return false; }
}

/** The files of Office 97 to 2003 say at the start whether the rest is encrypted. */
function lockOf(file: Buffer): Opened['only'] {
  const old = isOld(file) ? read(file) : undefined;
  if (!old) return undefined;
  // PowerPoint starts with a number that's different when the rest is encrypted.
  const slides = streamOf(old, '/Current User');
  if (CFB.find(old, '/EncryptedSummary') || (slides && slides.length >= 16 && slides.readUInt32LE(12) === 0xf3d1c4df)) return 'powerpoint';
  const word = streamOf(old, '/WordDocument');
  if (word && word.length > 12 && word.readUInt16LE(10) & 0x100) return 'libreoffice';
  const excel = streamOf(old, '/Workbook') ?? streamOf(old, '/Book');
  // Records, each with its type and length. The one for a password, 0x2f, is before the first end, 0x0a.
  for (let at = 0; excel && at + 4 <= excel.length; at += 4 + excel.readUInt16LE(at + 2)) {
    const type = excel.readUInt16LE(at);
    if (type === 0x2f) return 'libreoffice';
    if (type === 0x0a) break;
  }
  return undefined;
}

export interface Opened {
  /** What was in the file, if it had a password. */
  data?: Buffer;
  macros: boolean;
  /** Who has to open it instead, because it has a password. The old files with Excel's own password are among these too. */
  only?: 'libreoffice' | 'powerpoint';
}

/** What to do before an Office file is read. Without a password, it tries the one that Excel itself tries. */
export function openOffice(file: Buffer, password = EVERYONE): Opened {
  const only = isLockedOpenDocument(file) ? 'libreoffice' : lockOf(file);
  let data: Buffer | undefined;
  if (isLocked(file)) data = unlock(file, password);
  else if (only === 'powerpoint' && OLD_SLIDES) {
    data = unlockSlides(file, password);
    if (!data) throw new WrongPassword();
  }
  return { ...(data && { data }), macros: hasMacros(data ?? file), ...(!data && { only }) };
}
