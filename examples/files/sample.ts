// Makes files to test with, and for demo.ts.
import CFB from 'cfb';
import { strToU8, zipSync } from 'fflate';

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
  'ppt/presentation.xml': `${XML}<p:presentation ${SLIDES}><p:sldIdLst>${slides.map((_, i) => `<p:sldId id="${256 + i}" r:id="s${i + 1}"/>`).join('')}</p:sldIdLst></p:presentation>`,
  ...Object.fromEntries(slides.flatMap(({ lines, notes = '' }, i) => [
    [`ppt/slides/slide${i + 1}.xml`, `${XML}<p:sld ${SLIDES}><p:cSld><p:spTree>${shape('title', lines.slice(0, 1))}${shape('body', lines.slice(1))}</p:spTree></p:cSld></p:sld>`],
    [`ppt/slides/_rels/slide${i + 1}.xml.rels`, links({ n: ['notesSlide', `../notesSlides/notesSlide${i + 1}.xml`] })],
    [`ppt/notesSlides/notesSlide${i + 1}.xml`, `${XML}<p:notes ${SLIDES}><p:cSld><p:spTree>${shape('body', [notes])}</p:spTree></p:cSld></p:notes>`],
  ])),
});
const SLIDES = `xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:r="${OFFICE}/relationships"`;
const shape = (type: string, lines: string[]) => `<p:sp><p:nvSpPr><p:cNvPr id="2" name="x"/><p:cNvSpPr/><p:nvPr><p:ph type="${type}"/></p:nvPr></p:nvSpPr><p:spPr/><p:txBody><a:bodyPr/>${lines.map((l) => `<a:p><a:r><a:t>${l}</a:t></a:r></a:p>`).join('')}</p:txBody></p:sp>`;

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
export const make3mf = (objects: string, build: string, more: Record<string, string | Buffer> = {}, unit = 'millimeter') => zip({
  '3D/3dmodel.model': `${XML}<model unit="${unit}" xmlns="http://schemas.microsoft.com/3dmanufacturing/core/2015/02"><metadata name="Title">Lamp</metadata><resources>${objects}</resources><build>${build}</build></model>`, ...more,
});
export const mesh3mf = (size: Corner) => {
  const all = boxOf(size).flat();
  return `<mesh><vertices>${all.map(([x, y, z]) => `<vertex x="${x}" y="${y}" z="${z}"/>`).join('')}</vertices><triangles>${all.flatMap((_, i) => (i % 3 ? [] : `<triangle v1="${i}" v2="${i + 1}" v3="${i + 2}"/>`)).join('')}</triangles></mesh>`;
};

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
