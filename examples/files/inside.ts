// The small picture that many CAD programs save in their files. It's all there is to see of a file that only the
// program itself can read.
import { find, read } from 'cfb';

const PNG = Buffer.from('\x89PNG\r\n\x1a\n', 'latin1');

/** The largest one. SolidWorks and Inventor have them among many other things in the file. */
export function pictureIn(file: Buffer): string | undefined {
  if (file.toString('latin1', 0, 2) === 'AC') return dwgPicture(file);
  const parts: Buffer[] = [];
  if (file.readUInt32BE(0) === 0xd0cf11e0) {
    const all = read(file, { type: 'buffer' });
    const named = find(all, 'PreviewPNG')?.content;
    parts.push(...(named ? [Buffer.from(named as Uint8Array)] : all.FileIndex.filter((f) => f.content?.length).map((f) => Buffer.from(f.content as Uint8Array))));
  } else parts.push(file);
  let best: Buffer | undefined;
  for (const part of parts) {
    for (let at = part.indexOf(PNG); at >= 0; at = part.indexOf(PNG, at + 8)) {
      const end = part.indexOf('IEND', at);
      if (end > 0 && end - at > (best?.length ?? 0)) best = part.subarray(at, end + 8);
    }
  }
  return best && `data:image/png;base64,${best.toString('base64')}`;
}

/** AutoCAD says where its pictures are: a number for what kind it is, where it starts and how long it is. */
function dwgPicture(file: Buffer): string | undefined {
  const at = file.readUInt32LE(13);
  if (!at || at + 21 > file.length) return undefined;
  for (let i = 0, entry = at + 21; i < Math.min(file[at + 20]!, 10) && entry + 9 <= file.length; i++, entry += 9) {
    const from = file.readUInt32LE(entry + 1);
    const data = file.subarray(from, from + file.readUInt32LE(entry + 5));
    if (file[entry] === 6 && data.length) return `data:image/png;base64,${data.toString('base64')}`;
    if (file[entry] !== 2 || data.length < 40) continue;
    // A BMP without its first 14 bytes, which say how long it is and where the colors end.
    const bits = data.readUInt16LE(14);
    const colors = data.readUInt32LE(32) || (bits <= 8 ? 1 << bits : 0);
    const head = Buffer.alloc(14);
    head.write('BM');
    head.writeUInt32LE(14 + data.length, 2);
    head.writeUInt32LE(14 + data.readUInt32LE(0) + colors * 4, 10);
    return `data:image/bmp;base64,${Buffer.concat([head, data]).toString('base64')}`;
  }
  return undefined;
}
