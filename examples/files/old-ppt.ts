// Takes the password off a .ppt, the PowerPoint files from before 2007, which LibreOffice can't do. It's only used with
// UNLOCK_OLD_PPT=1. The format is in Microsoft's [MS-PPT] and [MS-OFFCRYPTO], and how the parts of a picture are
// encrypted follows Apache POI (HSLFSlideShowEncrypted): see NOTICE.
import { createHash } from 'node:crypto';
import CFB from 'cfb';

const EDIT = 0x0ff5, LIST = 0x1772, LOCK = 0x2f14;
const sha1 = (...parts: Buffer[]) => { const h = createHash('sha1'); for (const p of parts) h.update(p); return h.digest(); };
const number = (n: number) => { const b = Buffer.alloc(4); b.writeUInt32LE(n); return b; };

/** RC4, which Node.js doesn't have anymore, because nobody should protect anything with it. Encrypting and decrypting are the same. */
export function rc4(key: Buffer): (data: Buffer) => Buffer {
  const s = Uint8Array.from({ length: 256 }, (_, i) => i);
  let [i, j] = [0, 0];
  const swap = () => { const a = s[i]!; s[i] = s[j]!; s[j] = a; };
  for (; i < 256; i++) { j = (j + s[i]! + key[i % key.length]!) & 255; swap(); }
  i = j = 0;
  return (data) => {
    const out = Buffer.allocUnsafe(data.length);
    for (let k = 0; k < data.length; k++) { i = (i + 1) & 255; j = (j + s[i]!) & 255; swap(); out[k] = data[k]! ^ s[(s[i]! + s[j]!) & 255]!; }
    return out;
  };
}

/** Every part of the file has a key of its own, made from the password and its number. */
export function keys(password: string, salt: Buffer, bits: number): (block: number) => Buffer {
  const base = sha1(salt, Buffer.from(password, 'utf16le'));
  return (block) => { const h = sha1(base, number(block)); return bits === 40 ? Buffer.concat([h.subarray(0, 5), Buffer.alloc(11)]) : h.subarray(0, bits / 8); };
}

/** The file without its password, or undefined if that's another one. */
export function unlockSlides(file: Buffer, password: string): Buffer | undefined {
  const old = CFB.read(file, { type: 'buffer' });
  const stream = (name: string) => { const found = CFB.find(old, name); return found && { found, data: Buffer.from(found.content as Uint8Array) }; };
  const [user, slides, pictures] = [stream('/Current User'), stream('/PowerPoint Document'), stream('/Pictures')];
  if (!user || !slides) throw new Error('It has no slides');
  const { data } = slides;

  // Where everything is: the last time it was saved, then the time before that, and so on.
  const places = new Map<number, number>(); // From the place to the number.
  const edits: number[] = [];
  let lock: number | undefined;
  for (let at = user.data.readUInt32LE(16); at && !edits.includes(at) && data.readUInt16LE(at + 2) === EDIT; at = data.readUInt32LE(at + 16)) {
    edits.push(at);
    const list = data.readUInt32LE(at + 20);
    if (data.readUInt16LE(list + 2) !== LIST) throw new Error('It has no list of its parts');
    const here = new Map<number, number>();
    for (let p = list + 8, end = p + data.readUInt32LE(list + 4); p + 4 <= end;) {
      const start = data.readUInt32LE(p);
      p += 4;
      for (let n = 0; n < start >>> 20; n++, p += 4) here.set((start & 0xfffff) + n, data.readUInt32LE(p));
    }
    for (const [id, place] of here) if (!places.has(place)) places.set(place, id);
    if (data.readUInt32LE(at + 4) >= 32) lock ??= here.get(data.readUInt32LE(at + 36));
  }
  if (lock === undefined || data.readUInt16LE(lock + 2) !== LOCK) throw new Error('It doesn\'t say how it\'s protected');

  const info = lock + 8;
  const header = info + 12;
  const check = header + data.readUInt32LE(info + 8);
  const kind = data.readUInt32LE(header + 8);
  if (kind !== 0x6801) throw new Error(`It's protected in a way (${kind.toString(16)}) that isn't supported`);
  const key = keys(password, data.subarray(check + 4, check + 20), data.readUInt32LE(header + 16) || 40);
  const first = rc4(key(0));
  const verifier = first(data.subarray(check + 20, check + 36));
  if (!sha1(verifier).equals(first(data.subarray(check + 40, check + 60)))) return undefined;

  for (const [place, id] of places) {
    if (place === lock) continue;
    const open = rc4(key(id));
    const head = open(data.subarray(place, place + 8));
    const end = place + 8 + head.readUInt32LE(4);
    if (end > data.length) throw new Error('A part of it is damaged');
    head.copy(data, place);
    open(data.subarray(place + 8, end)).copy(data, place + 8);
  }
  if (pictures) unlockPictures(pictures.data, key(0));

  // Now it says that it has no password.
  user.data.writeUInt32LE(0xe391c05f, 12);
  for (const at of edits) if (data.readUInt32LE(at + 4) >= 32) data.writeUInt32LE(0, at + 36);
  for (const s of [user, slides, pictures]) if (s) s.found.content = s.data;
  // The title and the author, encrypted in their own way.
  if (CFB.find(old, '/EncryptedSummary') && CFB.utils.cfb_del(old, '/EncryptedSummary')) CFB.utils.cfb_gc(old); // Or the list of what's in the file is damaged.
  return Buffer.from(CFB.write(old, { type: 'buffer' }) as Buffer);
}

/** Every field of a picture is encrypted from the start again. With `locking`, it puts the password on instead. */
export function unlockPictures(data: Buffer, key: Buffer, locking = false): void {
  let at = 0;
  const next = (length: number) => {
    const part = data.subarray(at, at + length);
    if (length < 0 || part.length < length) throw new Error('A picture in it is damaged');
    const other = rc4(key)(part);
    const open = locking ? Buffer.from(part) : other;
    other.copy(data, at);
    at += length;
    return open;
  };
  const head = () => { const h = next(8); return { more: h.readUInt16LE(0) >> 4, type: h.readUInt16LE(2), length: h.readUInt32LE(4) }; };
  while (at + 8 <= data.length) {
    let { more, type, length } = head();
    const end = at + length;
    if (type === 0xf007) {
      let name = 0;
      for (const [i, size] of [1, 1, 16, 2, 4, 4, 4, 1, 1, 1, 1].entries()) { const field = next(size); if (i === 8) name = field[0]!; }
      next(name);
      if (at === end) continue;
      ({ more, type } = head());
    }
    next(16);
    if ([0x217, 0x3d5, 0x46b, 0x543, 0x6e1, 0x6e3, 0x6e5, 0x7a9].includes(more)) next(16);
    next(type >= 0xf01a && type <= 0xf01c ? 34 : 1);
    next(end - at);
  }
}
