// Makes Outlook files to test with.
import CFB from 'cfb';

export interface Sample {
  subject: string;
  from: [name: string, email: string];
  to?: [name: string, email: string][];
  bcc?: [name: string, email: string][];
  sent?: Date;
  text?: string;
  html?: string;
  /** HTML packed in RTF, which is how Outlook itself saves most messages. */
  packed?: string;
  files?: { name: string; data: Buffer; id?: string }[];
}

const TEXT = 0x1f, BYTES = 0x102, NUMBER = 0x3, TIME = 0x40;
type Properties = [id: number, type: number, value: string | Buffer | number | Date][];

export function makeMessage(m: Sample): Buffer {
  const file = CFB.utils.cfb_new();
  const write = (folder: string, header: Buffer, properties: Properties) => {
    const list = properties.map(([id, type, value]) => {
      const entry = Buffer.alloc(16);
      entry.writeUInt16LE(type, 0);
      entry.writeUInt16LE(id, 2);
      entry.writeUInt32LE(6, 4);
      if (value instanceof Date) entry.writeBigUInt64LE(BigInt(value.getTime() + 11_644_473_600_000) * 10_000n, 8);
      else if (typeof value === 'number') entry.writeUInt32LE(value, 8);
      else {
        const data = typeof value === 'string' ? Buffer.from(value, 'utf16le') : value;
        entry.writeUInt32LE(data.length + (typeof value === 'string' ? 2 : 0), 8);
        CFB.utils.cfb_add(file, `${folder}__substg1.0_${hex(id)}${hex(type)}`, data);
      }
      return entry;
    });
    CFB.utils.cfb_add(file, `${folder}__properties_version1.0`, Buffer.concat([header, ...list]));
  };
  const hex = (n: number) => n.toString(16).toUpperCase().padStart(4, '0');

  const people = [...(m.to ?? []).map((p) => [...p, 1] as const), ...(m.bcc ?? []).map((p) => [...p, 3] as const)];
  const header = Buffer.alloc(32);
  for (const [at, n] of [[8, people.length], [12, m.files?.length ?? 0], [16, people.length], [20, m.files?.length ?? 0]] as const) header.writeUInt32LE(n, at);
  write('/', header, [
    [0x001a, TEXT, 'IPM.Note'], [0x0037, TEXT, m.subject], [0x0c1a, TEXT, m.from[0]], [0x0c1f, TEXT, m.from[1]], [0x3fde, NUMBER, 65001],
    ...(m.sent ? [[0x0039, TIME, m.sent]] as Properties : []),
    ...(m.text ? [[0x1000, TEXT, m.text]] as Properties : []),
    ...(m.html ? [[0x1013, BYTES, Buffer.from(m.html)]] as Properties : []),
    ...(m.packed ? [[0x1009, BYTES, pack(m.packed)]] as Properties : []),
  ]);
  people.forEach(([name, email, type], i) => write(`/__recip_version1.0_#${i.toString(16).padStart(8, '0')}/`, Buffer.alloc(8), [[0x0c15, NUMBER, type], [0x3001, TEXT, name], [0x3003, TEXT, email]]));
  (m.files ?? []).forEach((f, i) => write(`/__attach_version1.0_#${i.toString(16).padStart(8, '0')}/`, Buffer.alloc(8), [
    [0x3705, NUMBER, 1], [0x3001, TEXT, f.name], [0x3704, TEXT, f.name], [0x3707, TEXT, f.name], [0x3701, BYTES, f.data], ...(f.id ? [[0x3712, TEXT, f.id]] as Properties : []),
  ]));
  return Buffer.from(CFB.write(file, { type: 'buffer' }) as Buffer);
}

/** RTF that says it was made from HTML, marked as not compressed. Every tag is a group that other programs skip. */
function pack(html: string): Buffer {
  const escape = (s: string) => s.replace(/[\\{}]/g, '\\$&').replace(/[^\x00-\x7f]/g, (c) => `\\u${c.charCodeAt(0) << 16 >> 16}?`);
  const body = html.split(/(<[^>]*>)/).filter(Boolean).map((s) => (s.startsWith('<') ? `{\\*\\htmltag64 ${escape(s)}}` : escape(s))).join('');
  const rtf = Buffer.from(`{\\rtf1\\ansi\\ansicpg1252\\fromhtml1 \\deff0{\\fonttbl{\\f0\\fswiss Arial;}}\\uc1\\pard\\plain\\deftab360 \\f0\\fs24 ${body}}`, 'latin1');
  const header = Buffer.alloc(16);
  header.writeUInt32LE(rtf.length + 12, 0);
  header.writeUInt32LE(rtf.length, 4);
  header.write('MELA', 8, 'latin1');
  return Buffer.concat([header, rtf]);
}

/** A 2 by 2 pixel picture. */
export const PICTURE = Buffer.from('iVBORw0KGgoAAAANSUhEUgAAAAIAAAACCAIAAAD91JpzAAAAFklEQVR4nGNkYPjPwMDAwsDAwMDAAAAHBgECXGxhKwAAAABJRU5ErkJggg==', 'base64');
