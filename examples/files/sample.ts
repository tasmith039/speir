// Makes files to test with, and for demo.ts.
import { createCipheriv, createHash, createHmac } from 'node:crypto';
import { crc32, deflateSync } from 'node:zlib';
import CFB from 'cfb';
import { strToU8, unzipSync, zipSync } from 'fflate';
import { keys, rc4, unlockPictures } from './old-ppt.ts';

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

/** The same kind of picture from an iPhone: 120 by 60 pixels, red. */
export const HEIC = Buffer.from('AAAAJGZ0eXBoZWljAAAAAG1pZjFNaVBybWlhZk1pSEJoZWljAAABhW1ldGEAAAAAAAAAIWhkbHIAAAAAAAAAAHBpY3QAAAAAAAAAAAAAAAAAAAAAJGRpbmYAAAAcZHJlZgAAAAAAAAABAAAADHVybCAAAAABAAAADnBpdG0AAAAAAAEAAAAjaWluZgAAAAAAAQAAABVpbmZlAgAAAAABAABodmMxAAAAAOVpcHJwAAAAxGlwY28AAAATY29scm5jbHgAAgACAAaAAAAADGNsbGkAywBAAAAAFGlzcGUAAAAAAAAAeAAAADwAAAAJaXJvdAAAAAAQcGl4aQAAAAADCAgIAAAAcGh2Y0MBA3AAAACwAAAAAAAe8AD8/fj4AAALA6AAAQAXQAEMAf//A3AAAAMAsAAAAwAAAwAecCShAAEAIkIBAQNwAAADALAAAAMAAAMAHqAUIEHCt4h7kWVTcCAgYAiiAAEACUQBwGFyyEBTJAAAABlpcG1hAAAAAAAAAAEAAQaBAgMFhoQAAAAeaWxvYwAAAABEAAABAAEAAAABAAABuQAAAC8AAAABbWRhdAAAAAAAAAA/AAAAKygBr6L2RoF8//ww3//QL7L69zPsW/Z5rGiedef3se3/7TnQPm3F/Oc2s/w=', 'base64');

export const HOSTILE = ['<script>alert(1)</script>', '<img src=x onerror=alert(1)>', '<a href="javascript:alert(1)">a</a>', '<a href="java&#10;script:alert(1)">a</a>', '<iframe src="https://evil.example"></iframe>', '<form action="https://evil.example"><input name=password><button>Go</button></form>',
  '<svg><script>alert(1)</script></svg>', '<svg onload=alert(1)>', '<meta http-equiv=refresh content="0;url=https://evil.example">', '<base href="https://evil.example">', '<link rel=stylesheet href="https://evil.example">', '<object data=x></object>', '<embed src=x>',
  '<img src="data:image/svg+xml;base64,PHN2Zz4=">', '<a href="data:text/html,<script>alert(1)</script>">a</a>', '<style></style><script>alert(1)</script>', '<noscript><p title="</noscript><script>alert(1)</script>">', '<xml><o:p></o:p></xml>', '<div onmouseover="alert(1)">x</div>', '<img src="file:///etc/passwd">', '<img src="cid:%E0%A4%A">', '<a href="/files/x">a</a>', '<video src=x autoplay></video>', '<math><mi xlink:href="javascript:alert(1)">x</mi></math>'];
/** Inside a tag. As text on the page, everything is fine. */
export const DANGEROUS = /<(script|iframe|form|input|button|svg|meta|base|link|object|embed|xml|video|math)\b|<[^<>]*\s(on\w+=|href="(?!https?:|mailto:|tel:|#)|src="(?!https?:|data:image\/(png|gif|webp|bmp|jpeg);))/i;

const zip = (files: Record<string, string | Buffer>) => Buffer.from(zipSync(Object.fromEntries(Object.entries(files).map(([name, data]) => [name, typeof data === 'string' ? strToU8(data) : data])), { mtime: new Date(2026, 0, 1) })); // Always the same date, so the same file gets the same id.
const XML = '<?xml version="1.0" encoding="UTF-8" standalone="yes"?>';
const OFFICE = 'http://schemas.openxmlformats.org/officeDocument/2006';
const PACKAGE = 'http://schemas.openxmlformats.org/package/2006';
const links = (all: Record<string, [type: string, target: string]>) => `${XML}<Relationships xmlns="${PACKAGE}/relationships">${Object.entries(all).map(([id, [type, target]]) => `<Relationship Id="${id}" Type="${OFFICE}/relationships/${type}" Target="${target}"/>`).join('')}</Relationships>`;
const types = (all: Record<string, string>) => `${XML}<Types xmlns="${PACKAGE}/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Default Extension="png" ContentType="image/png"/>${Object.entries(all).map(([part, type]) => `<Override PartName="${part}" ContentType="application/vnd.openxmlformats-officedocument.${type}+xml"/>`).join('')}</Types>`;

/** `body` is WordprocessingML, and `top` is what's at the top of every page. */
export const makeWord = (body: string, picture = PICTURE, top = '') => zip({
  '[Content_Types].xml': types({ '/word/document.xml': 'wordprocessingml.document.main', ...(top && { '/word/header1.xml': 'wordprocessingml.header' }) }),
  '_rels/.rels': links({ r1: ['officeDocument', 'word/document.xml'] }),
  'word/_rels/document.xml.rels': links({ pic: ['image', 'media/image1.png'], ...(top && { top: ['header', 'header1.xml'] }) }),
  ...(top && { 'word/header1.xml': `${XML}<w:hdr xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">${paragraph(top)}</w:hdr>` }),
  'word/media/image1.png': picture,
  'word/document.xml': `${XML}<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:r="${OFFICE}/relationships" xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:pic="http://schemas.openxmlformats.org/drawingml/2006/picture"><w:body>${body}${top && '<w:sectPr><w:headerReference w:type="default" r:id="top"/></w:sectPr>'}</w:body></w:document>`,
});
export const paragraph = (text: string, style = '') => `<w:p>${style && `<w:pPr><w:pStyle w:val="${style}"/></w:pPr>`}<w:r><w:t xml:space="preserve">${text.replace(/&/g, '&amp;').replace(/</g, '&lt;')}</w:t></w:r></w:p>`;
export const wordPicture = '<w:p><w:r><w:drawing><wp:inline><wp:extent cx="1000" cy="1000"/><wp:docPr id="1" name="p"/><a:graphic><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/picture"><pic:pic><pic:blipFill><a:blip r:embed="pic"/></pic:blipFill></pic:pic></a:graphicData></a:graphic></wp:inline></w:drawing></w:r></w:p>';

/** Every sheet is its rows. A number is a cell of its own kind, and `style` 1 is a date. */
export const makeExcel = (sheets: { name: string; hidden?: boolean; merged?: string; part?: string; rows: (string | number | { value: number; style: number })[][] }[]) => zip({
  '[Content_Types].xml': types({ '/xl/workbook.xml': 'spreadsheetml.sheet.main', '/xl/styles.xml': 'spreadsheetml.styles', ...Object.fromEntries(sheets.map((_, i) => [`/xl/worksheets/${partOf(sheets, i)}`, 'spreadsheetml.worksheet'])) }),
  '_rels/.rels': links({ r1: ['officeDocument', 'xl/workbook.xml'] }),
  'xl/_rels/workbook.xml.rels': links({ styles: ['styles', 'styles.xml'], ...Object.fromEntries(sheets.map((_, i) => [`s${i + 1}`, ['worksheet', `worksheets/${partOf(sheets, i)}`] as [string, string]])) }),
  'xl/styles.xml': `${XML}<styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><fonts count="1"><font/></fonts><fills count="1"><fill/></fills><borders count="1"><border/></borders><cellStyleXfs count="1"><xf/></cellStyleXfs><cellXfs count="2"><xf numFmtId="0"/><xf numFmtId="14" applyNumberFormat="1"/></cellXfs></styleSheet>`,
  'xl/workbook.xml': `${XML}<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="${OFFICE}/relationships"><sheets>${sheets.map((s, i) => `<sheet name="${s.name.replace(/&/g, '&amp;').replace(/</g, '&lt;')}" sheetId="${i + 1}"${s.hidden ? ' state="hidden"' : ''} r:id="s${i + 1}"/>`).join('')}</sheets></workbook>`,
  ...Object.fromEntries(sheets.map((s, i) => [`xl/worksheets/${partOf(sheets, i)}`, `${XML}<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData>${s.rows.map((row, r) => `<row r="${r + 1}">${row.map((v, c) => {
    const at = `r="${String.fromCharCode(65 + c)}${r + 1}"`;
    return typeof v === 'string' ? `<c ${at} t="inlineStr"><is><t>${v.replace(/&/g, '&amp;').replace(/</g, '&lt;')}</t></is></c>` : typeof v === 'number' ? `<c ${at}><v>${v}</v></c>` : `<c ${at} s="${v.style}"><v>${v.value}</v></c>`;
  }).join('')}</row>`).join('')}</sheetData>${s.merged ? `<mergeCells count="1"><mergeCell ref="${s.merged}"/></mergeCells>` : ''}</worksheet>`])),
});

const partOf = (sheets: { part?: string }[], i: number) => sheets[i]!.part ?? `sheet${i + 1}.xml`;

/** Every slide is its lines, the first one its title, and what the speaker says. */
export const makeSlides = (slides: { lines: string[]; notes?: string }[]) => zip({
  '[Content_Types].xml': types({ '/ppt/presentation.xml': 'presentationml.presentation.main', ...Object.fromEntries(slides.flatMap((_, i) => [[`/ppt/slides/slide${i + 1}.xml`, 'presentationml.slide'], [`/ppt/notesSlides/notesSlide${i + 1}.xml`, 'presentationml.notesSlide']])) }),
  '_rels/.rels': links({ r1: ['officeDocument', 'ppt/presentation.xml'] }),
  'ppt/_rels/presentation.xml.rels': links(Object.fromEntries(slides.map((_, i) => [`s${i + 1}`, ['slide', `slides/slide${i + 1}.xml`] as [string, string]]))),
  'ppt/presentation.xml': `${XML}<p:presentation ${SLIDES}><p:sldIdLst>${slides.map((_, i) => `<p:sldId id="${256 + i}" r:id="s${i + 1}"/>`).join('')}</p:sldIdLst><p:sldSz cx="12192000" cy="6858000"/><p:notesSz cx="6858000" cy="9144000"/></p:presentation>`,
  ...Object.fromEntries(slides.flatMap(({ lines, notes = '' }, i) => [
    [`ppt/slides/slide${i + 1}.xml`, `${XML}<p:sld ${SLIDES}><p:cSld><p:spTree>${shape('title', lines.slice(0, 1))}${shape('body', lines.slice(1))}</p:spTree></p:cSld></p:sld>`],
    [`ppt/slides/_rels/slide${i + 1}.xml.rels`, links({ n: ['notesSlide', `../notesSlides/notesSlide${i + 1}.xml`] })],
    [`ppt/notesSlides/notesSlide${i + 1}.xml`, `${XML}<p:notes ${SLIDES}><p:cSld><p:spTree>${shape('body', [notes], true)}</p:spTree></p:cSld></p:notes>`],
  ])),
});
const SLIDES = `xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:r="${OFFICE}/relationships"`;
const shape = (type: string, lines: string[], notes = false) => `<p:sp><p:nvSpPr><p:cNvPr id="2" name="x"/><p:cNvSpPr/><p:nvPr><p:ph type="${type}"/></p:nvPr></p:nvSpPr><p:spPr><a:xfrm><a:off x="900000" y="${type === 'title' ? 500000 : 1900000}"/><a:ext cx="10400000" cy="${type === 'title' ? 1200000 : 4300000}"/></a:xfrm><a:prstGeom prst="rect"><a:avLst/></a:prstGeom></p:spPr><p:txBody><a:bodyPr/>${lines.map((l) => `<a:p><a:r>${notes ? '' : `<a:rPr lang="en" sz="${type === 'title' ? 4000 : 2400}"/>`}<a:t>${l}</a:t></a:r></a:p>`).join('')}</p:txBody></p:sp>`;

export function makePdf(text: string): Buffer {
  const content = `BT /F1 12 Tf 72 720 Td (${text}) Tj ET`;
  const objects = ['<< /Type /Catalog /Pages 2 0 R >>', '<< /Type /Pages /Kids [3 0 R] /Count 1 >>', '<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>', `<< /Length ${content.length} >>\nstream\n${content}\nendstream`, '<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>'];
  let file = '%PDF-1.4\n';
  const places = objects.map((o, i) => { const at = file.length; file += `${i + 1} 0 obj\n${o}\nendobj\n`; return at; });
  const table = file.length;
  file += `xref\n0 ${objects.length + 1}\n0000000000 65535 f \n${places.map((p) => `${String(p).padStart(10, '0')} 00000 n \n`).join('')}trailer\n<< /Size ${objects.length + 1} /Root 1 0 R >>\nstartxref\n${table}\n%%EOF\n`;
  return Buffer.from(file, 'latin1');
}

/** DXF is a list of numbers and values, each on a line of its own. Here they're written `0|LINE|8|walls|…`. */
const pairs = (s: string) => `${s.trim().split(/\s*\|\s*/).join('\r\n')}\r\n`;
/** `model` is what's in the model, `sheets` what's on each sheet, and `blocks` what can be there many times. */
export const makeDxf = ({ header = '', blocks = {}, model = '', sheets = {} }: { header?: string; blocks?: Record<string, string>; model?: string; sheets?: Record<string, string> }) => {
  const papers = Object.entries(sheets);
  const block = (name: string, inside: string) => `0|BLOCK|2|${name}|70|0|10|0|20|0|${inside}|0|ENDBLK|`;
  return Buffer.from(pairs(`0|SECTION|2|HEADER|9|$INSUNITS|70|4|${header}0|ENDSEC|0|SECTION|2|TABLES|0|TABLE|2|BLOCK_RECORD|${papers.map((_, i) => `0|BLOCK_RECORD|5|A${i}|2|*Paper_Space${i || ''}|`).join('')}0|ENDTAB|0|ENDSEC|
    0|SECTION|2|BLOCKS|${Object.entries(blocks).map(([name, inside]) => block(name, inside)).join('')}${papers.map(([, inside], i) => block(`*Paper_Space${i || ''}`, inside)).join('')}0|ENDSEC|
    0|SECTION|2|ENTITIES|${model}|0|ENDSEC|0|SECTION|2|OBJECTS|${papers.map(([name], i) => `0|LAYOUT|100|AcDbPlotSettings|1|printer|100|AcDbLayout|1|${name}|71|${i + 1}|330|A${i}|`).join('')}0|ENDSEC|0|EOF`.replace(/\|\|/g, '|').replace(/\n\s*/g, '')));
};
export const dxfLine = (x0: number, y0: number, x1: number, y1: number, layer = 'walls') => `0|LINE|8|${layer}|10|${x0}|20|${y0}|11|${x1}|21|${y1}|`;
export const dxfText = (text: string, x = 0, y = 0) => `0|TEXT|8|notes|10|${x}|20|${y}|40|2|1|${text}|`;

type Corner = [x: number, y: number, z: number];
/** The 12 triangles of a box. */
export const boxOf = ([a, b, c]: Corner): Corner[][] => [[0, 1, 3, 2], [4, 6, 7, 5], [0, 4, 5, 1], [2, 3, 7, 6], [0, 2, 6, 4], [1, 5, 7, 3]].map((face) => face.map((i): Corner => [i & 4 ? a : 0, i & 2 ? b : 0, i & 1 ? c : 0])).flatMap(([p, q, r, s]) => [[p!, q!, r!], [p!, r!, s!]]);

export function makeStl(size: Corner, name?: string): Buffer {
  const all = boxOf(size);
  if (name) return Buffer.from(`solid ${name}\n${all.map((t) => `facet normal 0 0 0\nouter loop\n${t.map((c) => `vertex ${c.join(' ')}\n`).join('')}endloop\nendfacet\n`).join('')}endsolid\n`);
  const file = Buffer.alloc(84 + all.length * 50);
  file.writeUInt32LE(all.length, 80);
  all.forEach((t, i) => t.flat().forEach((n, k) => file.writeFloatLE(n, 84 + i * 50 + 12 + k * 4)));
  return file;
}

/** `objects` and `build` are 3MF, and `more` is what a slicer saves next to them. */
export const make3mf = (objects: string, build: string, more: Record<string, string | Buffer> = {}, unit = 'millimeter', title = 'Lamp') => zip({
  '3D/3dmodel.model': `${XML}<model unit="${unit}" xmlns="http://schemas.microsoft.com/3dmanufacturing/core/2015/02"><metadata name="Title">${title}</metadata><resources>${objects}</resources><build>${build}</build></model>`, ...more,
});
export const mesh3mf = (size: Corner) => {
  const all = boxOf(size).flat();
  return `<mesh><vertices>${all.map(([x, y, z]) => `<vertex x="${x}" y="${y}" z="${z}"/>`).join('')}</vertices><triangles>${all.flatMap((_, i) => (i % 3 ? [] : `<triangle v1="${i}" v2="${i + 1}" v3="${i + 2}"/>`)).join('')}</triangles></mesh>`;
};

/** A ball, or a flat ring with a `hole`. `paint` gives the code of a triangle's color at a height from -1 to 1. */
export function ball3mf(radius: number, { flat = 1, hole = 0, paint = () => '' }: { flat?: number; hole?: number; paint?: (height: number) => string } = {}): string {
  const [around, up] = [48, 32];
  const corners: string[] = [];
  const faces: string[] = [];
  for (let u = 0; u <= up; u++) for (let a = 0; a < around; a++) {
    const [v, h] = [(a / around) * 2 * Math.PI, hole ? (u / up) * 2 * Math.PI : (u / up - 0.5) * Math.PI];
    const r = hole ? (radius + hole) / 2 + ((radius - hole) / 2) * Math.cos(h) : radius * Math.cos(h);
    corners.push(`<vertex x="${(r * Math.cos(v)).toFixed(3)}" y="${(r * Math.sin(v)).toFixed(3)}" z="${(radius * flat * (1 + Math.sin(h))).toFixed(3)}"/>`);
    if (u === up) continue;
    const [p, q] = [u * around + a, u * around + ((a + 1) % around)];
    const code = paint(Math.sin(((u + 0.5) / up - 0.5) * Math.PI));
    for (const [x, y, z] of [[p, q, q + around], [p, q + around, p + around]]) faces.push(`<triangle v1="${x}" v2="${y}" v3="${z}"${code && ` paint_color="${code}"`}/>`);
  }
  return `<mesh><vertices>${corners.join('')}</vertices><triangles>${faces.join('')}</triangles></mesh>`;
}

export interface BambuPlate { name: string; seconds?: number; grams?: number; parts: { name: string; mesh: string; filament: number; at: Corner }[] }
/** A project as Bambu Studio saves it: several plates, each with what's printed at once. */
export function makeBambu(title: string, filaments: { name: string; type: string; color: string }[], plates: BambuPlate[], more: Record<string, string | Buffer> = {}): Buffer {
  let id = 0;
  const all = plates.map((plate) => ({ ...plate, parts: plate.parts.map((part) => ({ ...part, id: ++id })) }));
  const value = (key: string, v: string | number) => `<metadata key="${key}" value="${v}"/>`;
  return make3mf(
    all.flatMap(({ parts }) => parts.map((p) => `<object id="${p.id}" type="model">${p.mesh}</object>`)).join(''),
    all.flatMap(({ parts }, i) => parts.map((p) => `<item objectid="${p.id}" transform="1 0 0 0 1 0 0 0 1 ${p.at[0] + i * 300} ${p.at[1]} ${p.at[2]}"/>`)).join(''),
    {
      'Metadata/model_settings.config': `<config>${all.flatMap(({ parts }) => parts.map((p) => `<object id="${p.id}">${value('name', p.name)}${value('extruder', p.filament)}</object>`)).join('')}${all.map((plate, i) => `<plate>${value('plater_id', i + 1)}${value('plater_name', plate.name)}${plate.parts.map((p) => `<model_instance>${value('object_id', p.id)}${value('instance_id', 0)}</model_instance>`).join('')}</plate>`).join('')}</config>`,
      'Metadata/slice_info.config': `<config><header/>${all.map((p, i) => (p.seconds ? `<plate>${value('index', i + 1)}${value('prediction', p.seconds)}${value('weight', p.grams ?? 0)}</plate>` : '')).join('')}</config>`,
      'Metadata/project_settings.config': JSON.stringify({ printer_model: 'Bambu Lab P2S', filament_colour: filaments.map((f) => f.color), filament_type: filaments.map((f) => f.type), filament_settings_id: filaments.map((f) => `${f.name} @BBL P2S`) }),
      ...more,
    }, 'millimeter', title);
}

/** A box with flat sides, as CAD programs exchange them. */
export function makeStep(size: Corner, name: string): Buffer {
  const lines: string[] = [];
  const put = (s: string) => `#${lines.push(s)}`;
  const context = put('( GEOMETRIC_REPRESENTATION_CONTEXT(3) GLOBAL_UNIT_ASSIGNED_CONTEXT((#2,#3,#4)) REPRESENTATION_CONTEXT(\'\',\'\') )');
  for (const unit of ['LENGTH_UNIT() NAMED_UNIT(*) SI_UNIT(.MILLI.,.METRE.)', 'NAMED_UNIT(*) PLANE_ANGLE_UNIT() SI_UNIT($,.RADIAN.)', 'NAMED_UNIT(*) SI_UNIT($,.STERADIAN.) SOLID_ANGLE_UNIT()']) put(`( ${unit} )`);
  const points = new Map<string, string>();
  const corner = (c: Corner) => { const at = c.map((n) => n.toFixed(1)).join(','); return points.get(at) ?? points.set(at, put(`CARTESIAN_POINT('',(${at}))`)).get(at)!; };
  const plane = (t: Corner[]) => {
    const flat = [0, 1, 2].find((k) => t.every((c) => c[k] === t[0]![k]))!;
    const direction = (k: number) => put(`DIRECTION('',(${[0, 1, 2].map((i) => (i === k ? '1.' : '0.')).join(',')}))`);
    return put(`PLANE('',${put(`AXIS2_PLACEMENT_3D('',${corner(t[0]!)},${direction(flat)},${direction((flat + 1) % 3)})`)})`);
  };
  const faces = boxOf(size).map((t) => put(`FACE_SURFACE('',(${put(`FACE_OUTER_BOUND('',${put(`POLY_LOOP('',(${t.map(corner).join(',')}))`)},.T.)`)}),${plane(t)},.T.)`));
  const shape = put(`FACETED_BREP_SHAPE_REPRESENTATION('',(${put(`FACETED_BREP('${name}',${put(`CLOSED_SHELL('',(${faces.join(',')}))`)})`)}),${context})`);
  const app = put('APPLICATION_CONTEXT(\'automotive design\')');
  const product = put(`PRODUCT('${name}','${name}','',(${put(`PRODUCT_CONTEXT('',${app},'mechanical')`)}))`);
  const definition = put(`PRODUCT_DEFINITION('','',${put(`PRODUCT_DEFINITION_FORMATION('','',${product})`)},${put(`PRODUCT_DEFINITION_CONTEXT('part definition',${app},'design')`)})`);
  put(`SHAPE_DEFINITION_REPRESENTATION(${put(`PRODUCT_DEFINITION_SHAPE('','',${definition})`)},${shape})`);
  return Buffer.from(`ISO-10303-21;\nHEADER;\nFILE_DESCRIPTION((''),'2;1');\nFILE_NAME('${name}','2026-05-04T10:00:00',(''),(''),'','','');\nFILE_SCHEMA(('AUTOMOTIVE_DESIGN { 1 0 10303 214 1 1 1 1 }'));\nENDSEC;\nDATA;\n${lines.map((l, i) => `#${i + 1}=${l};\n`).join('')}ENDSEC;\nEND-ISO-10303-21;\n`);
}

/** Two layers, each a square with a line through it. */
export const GCODE = `; generated by PrusaSlicer 2.9.2
G28 ; home
G21
G90
M83
G1 X0 Y0 Z5 F3000
G1 X50 E8 ; clean the nozzle
${[0.2, 0.4].map((z) => `;LAYER_CHANGE\n;Z:${z}\nG1 Z${z}\nG0 X10 Y10\n;TYPE:External perimeter\nG1 X30 E1\nG1 Y30 E1\nG1 X10 E1\nG1 Y10 E1\n;TYPE:Internal infill\nG1 X30 Y30 E1.4\n`).join('')}
; estimated printing time (normal mode) = 1h 2m 3s
; filament used [g] = 12.34
; filament_type = PETG
`;

/**
 * The same Office file with a macro in it, as `code` in Visual Basic, for a name that ends in .xlsm, .docm or .pptm. How
 * macros are saved is in Microsoft's [MS-OVBA]. There's no compiled code, so Office compiles it when it opens the file.
 */
export function withMacros(file: Buffer, code = 'Sub Hello()\r\n    MsgBox "Hello"\r\nEnd Sub\r\n'): Buffer {
  const parts = Object.fromEntries(Object.entries(unzipSync(file)).map(([name, data]) => [name, Buffer.from(data).toString('latin1')]));
  const [folder, main, type] = parts['xl/workbook.xml'] ? ['xl', 'workbook', 'ms-excel.sheet'] : parts['word/document.xml'] ? ['word', 'document', 'ms-word.document'] : ['ppt', 'presentation', 'ms-powerpoint.presentation'];
  const change = (name: string, from: string | RegExp, to: string) => { parts[name] = parts[name]!.replace(from, to); };
  change('[Content_Types].xml', new RegExp(`(PartName="/${folder}/${main}.xml" ContentType=")[^"]*`), `$1application/vnd.${type}.macroEnabled.main+xml`);
  change('[Content_Types].xml', '</Types>', `<Override PartName="/${folder}/vbaProject.bin" ContentType="application/vnd.ms-office.vbaProject"/></Types>`);
  change(`${folder}/_rels/${main}.xml.rels`, '</Relationships>', '<Relationship Id="macros" Type="http://schemas.microsoft.com/office/2006/relationships/vbaProject" Target="vbaProject.bin"/></Relationships>');
  // Excel and Word have a module for the file itself, and Excel one for every sheet too.
  const own: [name: string, base: string][] = folder === 'word' ? [['ThisDocument', '1Normal.ThisDocument']] : [];
  if (folder === 'xl') {
    own.push(['ThisWorkbook', '0{00020819-0000-0000-C000-000000000046}']);
    change('xl/workbook.xml', '<sheets>', '<workbookPr codeName="ThisWorkbook"/><sheets>');
    Object.keys(parts).filter((name) => name.startsWith('xl/worksheets/')).forEach((name, i) => {
      own.push([`Sheet${i + 1}`, '0{00020820-0000-0000-C000-000000000046}']);
      change(name, '<sheetData>', `<sheetPr codeName="Sheet${i + 1}"/><sheetData>`);
    });
  }
  return zip({ ...Object.fromEntries(Object.entries(parts).map(([name, data]) => [name, Buffer.from(data, 'latin1')])), [`${folder}/vbaProject.bin`]: visualBasic(own, code) });
}

function visualBasic(own: [name: string, base: string][], code: string): Buffer {
  const number = (n: number, bytes = 4) => { const b = Buffer.alloc(bytes); b.writeUIntLE(n, 0, bytes); return b; };
  const wide = (s: string) => Buffer.from(s, 'utf16le');
  const part = (id: number, data: string | Buffer = '') => Buffer.concat([number(id, 2), number(data.length), Buffer.from(data as string)]);
  /** One block in the format for compressed text, with nothing in it compressed. */
  const pack = (data: Buffer) => {
    if (data.length > 3600) throw new Error('Too much code for one block');
    const inside = Buffer.concat(Array.from({ length: Math.ceil(data.length / 8) }, (_, i) => Buffer.concat([number(0, 1), data.subarray(i * 8, i * 8 + 8)])));
    return Buffer.concat([number(1, 1), number(0xb000 | (inside.length - 1), 2), inside]);
  };
  const modules = [
    ...own.map(([name, base]) => ({ name, type: 0x22, code: `Attribute VB_Name = "${name}"\r\nAttribute VB_Base = "${base}"\r\nAttribute VB_GlobalNameSpace = False\r\nAttribute VB_Creatable = False\r\nAttribute VB_PredeclaredId = True\r\nAttribute VB_Exposed = True\r\nAttribute VB_TemplateDerived = ${base.startsWith('1') ? 'True' : 'False'}\r\nAttribute VB_Customizable = True\r\n` })),
    { name: 'Module1', type: 0x21, code: `Attribute VB_Name = "Module1"\r\n${code}` },
  ];
  const list = Buffer.concat([
    part(1, number(1)), part(2, number(0x409)), part(0x14, number(0x409)), part(3, number(1252, 2)), part(4, 'VBAProject'), part(5), part(0x40), part(6), part(0x3d), part(7, number(0)), part(8, number(0)),
    number(9, 2), number(4), number(1), number(1, 2), part(0xc), part(0x3c), // The version, whose length doesn't count its last two bytes.
    ...[['stdole', '*\\G{00020430-0000-0000-C000-000000000046}#2.0#0#C:\\Windows\\System32\\stdole2.tlb#OLE Automation']].flatMap(([name, where]) => [part(0x16, name), part(0x3e, wide(name!)), part(0xd, Buffer.concat([number(where!.length), Buffer.from(where!), Buffer.alloc(6)]))]),
    part(0xf, number(modules.length, 2)), part(0x13, number(0xffff, 2)),
    ...modules.flatMap(({ name, type }) => [part(0x19, name), part(0x47, wide(name)), part(0x1a, name), part(0x32, wide(name)), part(0x1c), part(0x48), part(0x31, number(0)), part(0x1e, number(0)), part(0x2c, number(0xffff, 2)), part(type), part(0x2b)]),
    part(0x10),
  ]);
  const id = '{5B1C7A10-52E1-4B0C-9D57-0F3E6A2C4D11}';
  /** Who may change or see the code: everybody. */
  const hidden = (data: Buffer) => {
    const seed = 0x20, key = [...id].reduce((n, c) => n + c.charCodeAt(0), 0) & 255;
    const out = [seed, seed ^ 2, seed ^ key];
    let last = key;
    for (const b of Buffer.concat([Buffer.alloc((seed & 6) / 2), number(data.length), data])) { out.push(b ^ ((out.at(-2)! + last) & 255)); last = b; }
    return Buffer.from(out).toString('hex').toUpperCase();
  };
  const says = [`ID="${id}"`, ...own.map(([name]) => `Document=${name}/&H00000000`), 'Module=Module1', 'Name="VBAProject"', 'HelpContextID="0"', 'VersionCompatible32="393222000"', `CMG="${hidden(Buffer.alloc(4))}"`, `DPB="${hidden(Buffer.alloc(1))}"`, `GC="${hidden(Buffer.from([255]))}"`,
    '', '[Host Extender Info]', '&H00000001={3832D640-CF90-11CF-8E43-00A0C911005A};VBE;&H00000000', '', '[Workspace]', ...modules.map(({ name }) => `${name}=0, 0, 0, 0, C`), ''].join('\r\n');
  const file = CFB.utils.cfb_new();
  for (const { name, code } of modules) CFB.utils.cfb_add(file, `/VBA/${name}`, pack(Buffer.from(code, 'latin1')));
  CFB.utils.cfb_add(file, '/VBA/dir', pack(list));
  CFB.utils.cfb_add(file, '/VBA/_VBA_PROJECT', Buffer.from('cc61ffff000000', 'hex'));
  CFB.utils.cfb_add(file, '/PROJECT', Buffer.from(says));
  CFB.utils.cfb_add(file, '/PROJECTwm', Buffer.concat([...modules.map(({ name }) => Buffer.concat([Buffer.from(`${name}\0`), wide(`${name}\0`)])), Buffer.alloc(2)]));
  CFB.utils.cfb_del(file, '/\u0001Sh33tJ5');
  CFB.utils.cfb_gc(file);
  return Buffer.from(CFB.write(file, { type: 'buffer' }) as Buffer);
}

/** Puts a password on a .ppt from before 2007, as PowerPoint did it from 2003 on. For files that were saved once, without changes added later. */
export function lockOldSlides(file: Buffer, password: string, bits = 128): Buffer {
  const number = (n: number) => { const b = Buffer.alloc(4); b.writeUInt32LE(n); return b; };
  const record = (type: number, data: Buffer) => { const head = Buffer.alloc(8); head.writeUInt16LE(type, 2); head.writeUInt32LE(data.length, 4); return Buffer.concat([head, data]); };
  const all = CFB.read(file, { type: 'buffer' });
  const stream = (name: string) => CFB.find(all, name)!;
  const [user, slides, pictures] = ['/Current User', '/PowerPoint Document', '/Pictures'].map((name) => Buffer.from(stream(name).content as Uint8Array)) as [Buffer, Buffer, Buffer];
  const edit = slides.subarray(user.readUInt32LE(16));
  const list = slides.subarray(edit.readUInt32LE(20));
  const count = list.readUInt32LE(8) >>> 20;
  if (edit.readUInt32LE(16) || list.readUInt32LE(4) !== 4 + count * 4) throw new Error('It was saved more than once');
  const salt = Buffer.from('0123456789abcdef');
  const key = keys(password, salt, bits);
  const places = Array.from({ length: count }, (_, i) => list.readUInt32LE(12 + i * 4));
  const first = list.readUInt32LE(8) & 0xfffff;
  places.forEach((at, i) => { const part = slides.subarray(at, at + 8 + slides.readUInt32LE(at + 4)); rc4(key(first + i))(part).copy(part); });
  const check = Buffer.from('a random number!');
  const open = rc4(key(0));
  const lock = record(0x2f14, Buffer.concat([
    number(0x20002), number(4), number(34), number(4), number(0), number(0x6801), number(0x8004), number(bits), number(1), Buffer.alloc(8), Buffer.alloc(2), // No name for the program that made it.
    number(16), salt, open(check), number(20), open(createHash('sha1').update(check).digest()),
  ]));
  lock.writeUInt16LE(0xf, 0);
  const start = edit.readUInt32LE(20); // The list and the edit are last, and they're written again behind the lock.
  const parts = record(0x1772, Buffer.concat([number(((count + 1) << 20 | first) >>> 0), ...places.map(number), number(start)]));
  const last = record(0xff5, Buffer.concat([edit.subarray(8, 36), number(first + count)]));
  last.writeUInt32LE(start + lock.length, 20);
  last.writeUInt32LE(first + count + 1, 28);
  user.writeUInt32LE(0xf3d1c4df, 12);
  user.writeUInt32LE(start + lock.length + parts.length, 16);
  if (pictures.length) unlockPictures(pictures, key(0), true);
  for (const [name, content] of [['/Current User', user], ['/PowerPoint Document', Buffer.concat([slides.subarray(0, start), lock, parts, last])], ['/Pictures', pictures]] as const) Object.assign(stream(name), { content, size: content.length });
  return Buffer.from(CFB.write(all, { type: 'buffer' }) as Buffer);
}

/** `at` gives the color of every pixel. */
export function makePng(width: number, height: number, at: (x: number, y: number) => [red: number, green: number, blue: number]): Buffer {
  const chunk = (type: string, data: Buffer) => { const b = Buffer.alloc(12 + data.length); b.writeUInt32BE(data.length); b.write(type, 4, 'latin1'); data.copy(b, 8); b.writeUInt32BE(crc32(b.subarray(4, 8 + data.length)), 8 + data.length); return b; };
  const head = Buffer.from('00000000000000000802000000', 'hex');
  head.writeUInt32BE(width);
  head.writeUInt32BE(height, 4);
  const rows = Buffer.concat(Array.from({ length: height }, (_, y) => Buffer.from([0, ...Array.from({ length: width }, (_, x) => at(x, y)).flat()])));
  return Buffer.concat([Buffer.from('\x89PNG\r\n\x1a\n', 'latin1'), chunk('IHDR', head), chunk('IDAT', deflateSync(rows)), chunk('IEND', Buffer.alloc(0))]);
}

/** Puts a password on an Office file, the way Office does it since 2010. Office uses random numbers where this always has the same. */
export function makeLocked(file: Buffer, password: string): Buffer {
  const hash = (...parts: Buffer[]) => { const h = createHash('sha512'); for (const p of parts) h.update(p); return h.digest(); };
  const number = (n: number) => { const b = Buffer.alloc(4); b.writeUInt32LE(n); return b; };
  const encrypt = (secret: Buffer, iv: Buffer, data: Buffer) => {
    const c = createCipheriv('aes-256-cbc', secret, iv).setAutoPadding(false);
    return Buffer.concat([c.update(Buffer.concat([data, Buffer.alloc(-data.length & 15)])), c.final()]);
  };
  const [salt, own, secret, input] = ['password', 'file', 'secret', 'input'].map((s) => hash(Buffer.from(s))) as [Buffer, Buffer, Buffer, Buffer];
  const [saltP, saltF, key, check] = [salt.subarray(0, 16), own.subarray(0, 16), secret.subarray(0, 32), input.subarray(0, 16)];
  let base = hash(saltP, Buffer.from(password, 'utf16le'));
  for (let i = 0; i < 100_000; i++) base = hash(number(i), base);
  const part = (purpose: string, data: Buffer) => encrypt(hash(base, Buffer.from(purpose, 'hex')).subarray(0, 32), saltP, data).toString('base64');
  const settings = 'saltSize="16" blockSize="16" keyBits="256" hashSize="64" cipherAlgorithm="AES" cipherChaining="ChainingModeCBC" hashAlgorithm="SHA512"';
  const size = Buffer.alloc(8);
  size.writeBigUInt64LE(BigInt(file.length));
  const data = Buffer.concat([size, ...Array.from({ length: Math.ceil(file.length / 4096) }, (_, i) => encrypt(key, hash(saltF, number(i)).subarray(0, 16), file.subarray(i * 4096, (i + 1) * 4096)))]);
  const keyed = (purpose: string, value: Buffer) => encrypt(key, hash(saltF, Buffer.from(purpose, 'hex')).subarray(0, 16), value);
  const sealed = createHmac('sha512', own).update(data).digest();
  const info = `<?xml version="1.0" encoding="UTF-8" standalone="yes"?>\r\n<encryption xmlns="http://schemas.microsoft.com/office/2006/encryption" xmlns:p="http://schemas.microsoft.com/office/2006/keyEncryptor/password"><keyData ${settings} saltValue="${saltF.toString('base64')}"/><dataIntegrity encryptedHmacKey="${keyed('5fb2ad010cb9e1f6', own).toString('base64')}" encryptedHmacValue="${keyed('a0677f02b22c8433', sealed).toString('base64')}"/><keyEncryptors><keyEncryptor uri="http://schemas.microsoft.com/office/2006/keyEncryptor/password"><p:encryptedKey spinCount="100000" ${settings} saltValue="${saltP.toString('base64')}" encryptedVerifierHashInput="${part('fea7d2763b4b9e79', check)}" encryptedVerifierHashValue="${part('d7aa0f6d3061344e', hash(check))}" encryptedKeyValue="${part('146e0be7abacd0d6', key)}"/></keyEncryptor></keyEncryptors></encryption>`;
  const outer = CFB.utils.cfb_new();
  CFB.utils.cfb_add(outer, '/EncryptionInfo', Buffer.concat([Buffer.from('0400040040000000', 'hex'), Buffer.from(info)]));
  CFB.utils.cfb_add(outer, '/EncryptedPackage', data);
  return Buffer.from(CFB.write(outer, { type: 'buffer' }) as Buffer);
}
