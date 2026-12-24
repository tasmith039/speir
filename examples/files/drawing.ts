// Draws DXF files, which every CAD program can save, and which dwg.ts makes of AutoCAD's own .dwg. Each sheet becomes an
// SVG picture that only has shapes and text in it.
import iconv from 'iconv-lite';
import { escape } from './safe.ts';

export interface Drawing {
  /** The model, and each sheet that was laid out to print. */
  sheets: string[];
  /** Everything written in it that can be seen, and the names of its layers. */
  text: string;
  title?: string;
  facts?: string;
  note?: string;
}

/** What it holds is a list of numbered values, and what a number means depends on the type. */
interface Entity { type: string; codes: number[]; values: string[]; children: Entity[] }
interface File { header: Map<string, string>; tables: Entity[]; blocks: Map<string, Block>; entities: Entity[]; layouts: Entity[] }
interface Block { record: Entity; entities: Entity[] }

/** How much is drawn of a sheet, in numbers and in steps. A small file can ask for billions of lines. */
const NUMBERS = 6_000_000;
const STEPS = 3_000_000;
const SHEETS = 40;

export function readDrawing(file: Buffer): Drawing {
  const dxf = parse(file);
  const layers = layersOf(dxf);
  const sheets = sheetsOf(dxf);
  const texts = new Set<string>();
  const shown: string[] = [];
  const missing = new Set<string>();
  let facts: string[] = [];
  let whole = true;
  for (const { name, entities } of sheets) {
    const sheet = draw(dxf, entities);
    for (const t of sheet.missing) missing.add(t);
    if (!sheet.shapes.length) continue;
    for (const t of sheet.texts) texts.add(t);
    whole &&= !sheet.full;
    if (!shown.length && name === MODEL) facts = sizeOf(sheet, dxf);
    shown.push(name);
  }
  const solids = [...missing].some((t) => SOLIDS.has(t));
  const others = [...missing].some((t) => !SOLIDS.has(t));
  if (!shown.length) return { sheets: [], text: '', note: solids ? 'It only has 3D shapes, in a form that only a CAD program can show' : 'There is nothing in it that can be drawn' };
  const used = [...layers.keys()].filter((l) => l !== '0' && l.toLowerCase() !== 'defpoints');
  if (used.length) facts.push(used.length === 1 ? '1 layer' : `${used.length.toLocaleString('en')} layers`);
  const notes = [!whole && 'It\'s too large to show all of it', (solids || others) && `Not shown: ${[solids && '3D shapes', others && 'parts made with an add-on'].filter(Boolean).join(' and ')}, which only a CAD program can show`].filter(Boolean);
  const title = (dxf.header.get('$TITLE') ?? '').trim();
  return { sheets: shown, ...(title && { title }), text: [title, ...texts, ...used].filter(Boolean).join('\n'), ...(facts.length && { facts: facts.join(' · ') }), ...(notes.length && { note: notes.join('. ') }) };
}

/** One sheet as an SVG picture, on white. `number` is its place in `sheets`. */
export function drawSheet(file: Buffer, number: number): string {
  const dxf = parse(file);
  for (const { entities } of sheetsOf(dxf)) {
    const sheet = draw(dxf, entities);
    if (sheet.shapes.length && !number--) return sheet.toSvg();
  }
  throw new Error('There is no such sheet');
}

const MODEL = 'Model';
const SOLIDS = new Set(['3DSOLID', 'BODY', 'REGION', 'SURFACE', 'EXTRUDEDSURFACE', 'LOFTEDSURFACE', 'REVOLVEDSURFACE', 'SWEPTSURFACE', 'PLANESURFACE', 'NURBSURFACE', 'MESH']);
/** These have nothing to see, or only help to draw. */
const UNSEEN = new Set(['RAY', 'XLINE', 'SEQEND', 'LIGHT', 'SUN', 'OLEFRAME', 'OLE2FRAME', 'DGNUNDERLAY', 'DWFUNDERLAY', 'PDFUNDERLAY', 'ACIDBLOCKREFERENCE']);
const UNITS: Record<string, string> = { 1: 'in', 2: 'ft', 4: 'mm', 5: 'cm', 6: 'm', 7: 'km' };

function sizeOf({ bounds: [x0, y0, x1, y1] }: Sheet, dxf: File): string[] {
  const unit = UNITS[Number(dxf.header.get('$INSUNITS') ?? 0)];
  const round = (n: number) => Number(n.toPrecision(4)).toLocaleString('en', { maximumFractionDigits: 3 });
  return unit && x1 > x0 && y1 > y0 ? [`${round(x1 - x0)} × ${round(y1 - y0)} ${unit}`] : [];
}

function sheetsOf(dxf: File): { name: string; entities: Entity[] }[] {
  const onPaper = dxf.entities.filter((e) => num(e, 67) === 1);
  const model = [...dxf.entities.filter((e) => num(e, 67) !== 1), ...(dxf.blocks.get('*MODEL_SPACE')?.entities ?? [])];
  const blocks = new Map(dxf.tables.filter((e) => e.type === 'BLOCK_RECORD').map((e) => [str(e, 5), str(e, 2).toUpperCase()]));
  const papers = dxf.layouts.map((e) => {
    // The name of the layout comes after the settings for the printer, which have a name as well.
    const block = blocks.get(all(e, 330).at(-1) ?? '') ?? '';
    return { name: all(e, 1).at(-1)?.trim() ?? '', order: num(e, 71), block };
  }).filter((l) => l.block.startsWith('*PAPER_SPACE')).sort((a, b) => a.order - b.order).map(({ name, block }) => {
    const own = dxf.blocks.get(block)?.entities ?? [];
    return { name, entities: own.length ? own : block === '*PAPER_SPACE' ? onPaper : [] };
  });
  if (!papers.length && onPaper.length) papers.push({ name: 'Paper', entities: onPaper });
  const names = new Set([MODEL]);
  const drawn = papers.filter(({ entities }) => entities.some((e) => e.type !== 'VIEWPORT') || entities.filter(isWindow).length > 1) // An empty sheet comes with every new drawing.
    .slice(0, SHEETS).map(({ name, entities }, i) => {
      let unique = name || `Sheet ${i + 1}`;
      while (names.has(unique)) unique += ' ';
      names.add(unique);
      return { name: unique, entities };
    });
  return [{ name: MODEL, entities: model }, ...drawn];
}
/** A window in a sheet, through which you see the model. The first one is the sheet itself. */
const isWindow = (e: Entity) => e.type === 'VIEWPORT' && num(e, 69) !== 1 && num(e, 68, 1) !== 0 && !(num(e, 90) & 0x20000);

// ---- Reading the file

const str = (e: Entity, code: number, or = '') => { const i = e.codes.indexOf(code); return i < 0 ? or : e.values[i]!; };
const num = (e: Entity, code: number, or = 0) => { const i = e.codes.indexOf(code); return i < 0 ? or : Number(e.values[i]) || 0; };
const all = (e: Entity, code: number) => e.values.filter((_, i) => e.codes[i] === code);
const point = (e: Entity, code: number, or: Point = [0, 0, 0]): Point => (e.codes.includes(code) ? [num(e, code), num(e, code + 10), num(e, code + 20)] : or);
/** All the points with this code, each with the values that follow it. */
function* points(e: Entity, code: number): Generator<{ at: Point; from: number; to: number }> {
  let from = e.codes.indexOf(code);
  while (from >= 0) {
    let to = e.codes.indexOf(code, from + 1);
    const next = to;
    if (to < 0) to = e.codes.length;
    const get = (c: number) => { const i = e.codes.indexOf(c, from); return i < 0 || i >= to ? 0 : Number(e.values[i]) || 0; };
    yield { at: [get(code), get(code + 10), get(code + 20)], from, to };
    from = next;
  }
}

const PAGES: Record<string, string> = { 932: 'shift_jis', 936: 'gbk', 949: 'euc-kr', 950: 'big5', 1361: 'euc-kr' };

function parse(file: Buffer): File {
  const dxf: File = { header: new Map(), tables: [], blocks: new Map(), entities: [], layouts: [] };
  let section = '';
  let variable = '';
  let block: Block | undefined;
  let entity: Entity | undefined;
  let parent: Entity | undefined;
  let skip = false;

  const start = (type: string) => {
    if (type === 'EOF') return false;
    skip = false;
    entity = undefined;
    if (type === 'SECTION') { section = '?'; return true; }
    if (type === 'ENDSEC') { section = ''; parent = block = undefined; return true; }
    const made: Entity = { type, codes: [], values: [], children: [] };
    if (section === 'TABLES') { if (/^(LAYER|LTYPE|BLOCK_RECORD)$/.test(type)) dxf.tables.push(entity = made); }
    else if (section === 'OBJECTS') { if (type === 'LAYOUT') dxf.layouts.push(entity = made); }
    else if (section === 'BLOCKS' && type === 'BLOCK') { block = { record: entity = made, entities: [] }; parent = undefined; }
    else if (section === 'BLOCKS' && type === 'ENDBLK') { if (block) dxf.blocks.set(str(block.record, 2).toUpperCase(), block); block = undefined; }
    else if (section === 'ENTITIES' || (section === 'BLOCKS' && block)) {
      entity = made;
      if (parent && (type === 'VERTEX' || type === 'ATTRIB')) parent.children.push(made);
      else {
        parent = type === 'POLYLINE' || type === 'INSERT' ? made : undefined;
        if (type !== 'SEQEND') (block?.entities ?? dxf.entities).push(made);
      }
    }
    return true;
  };

  let any = false;
  eachPair(file, (code, value) => {
    if (code === 0) { any = true; return start(value.trim().toUpperCase()); }
    if (section === '?' && code === 2) section = value.trim().toUpperCase();
    else if (section === 'HEADER') { if (code === 9) variable = value.trim(); else if (!dxf.header.has(variable)) dxf.header.set(variable, value.trim()); }
    else if (code === 101) skip = true; // A second object in the same one, with numbers that mean something else.
    else if (entity && !skip && code < 999) { entity.codes.push(code); entity.values.push(value); }
    return true;
  });
  if (!any || !(dxf.entities.length || dxf.blocks.size)) throw new Error('It has no drawing in it');
  return dxf;
}

function eachPair(file: Buffer, pair: (code: number, value: string) => boolean) {
  const start = file.toString('latin1', 0, 100_000);
  if (start.startsWith('AutoCAD Binary DXF')) return eachBinary(file, pair);
  const version = /\$ACADVER\s+1\s+(\S+)/.exec(start)?.[1] ?? '';
  const page = /\$DWGCODEPAGE\s+3\s+\D*(\d+)/.exec(start)?.[1] ?? '1252';
  const bytes = file.subarray(file[0] === 0xef && file[1] === 0xbb && file[2] === 0xbf ? 3 : 0);
  const utf8 = version >= 'AC1021' ? bytes.toString('utf8') : undefined;
  const encoding = PAGES[page] ?? (page.length < 4 ? `cp${page}` : `win${page}`);
  let text = utf8 !== undefined && !utf8.includes('�') ? utf8 : iconv.decode(bytes, iconv.encodingExists(encoding) ? encoding : 'win1252');
  if (!text.includes('\n')) text = text.replaceAll('\r', '\n');
  let at = 0;
  const line = () => {
    const end = text.indexOf('\n', at);
    const found = end < 0 ? text.slice(at) : text.slice(at, text.charCodeAt(end - 1) === 13 ? end - 1 : end);
    at = end < 0 ? text.length : end + 1;
    return found;
  };
  while (at < text.length) {
    const code = line().trim();
    if (!/^-?\d+$/.test(code)) { if (code === '' && at >= text.length) return; throw new Error('It isn\'t a DXF file'); }
    if (!pair(Number(code), line())) return;
  }
}

/** The same in fewer bytes. How long a value is depends on its number. */
function eachBinary(file: Buffer, pair: (code: number, value: string) => boolean) {
  let at = 22;
  const wide = file[at + 1] === 0 && file[at] === 0 && file[at + 2] !== 0; // Before release 13, a number took one byte.
  while (at < file.length - 1) {
    let code = file[at]!;
    if (wide) { code = file.readInt16LE(at); at += 2; } else if (code === 255) { code = file.readInt16LE(at + 1); at += 3; } else at++;
    const bytes = (n: number, read: () => number | bigint) => { const v = String(read()); at += n; return v; };
    let value: string;
    if ((code >= 10 && code < 60) || (code >= 110 && code < 150) || (code >= 210 && code < 240) || (code >= 460 && code < 470) || (code >= 1010 && code < 1060)) value = bytes(8, () => file.readDoubleLE(at));
    else if ((code >= 60 && code < 80) || (code >= 170 && code < 180) || (code >= 270 && code < 290) || (code >= 370 && code < 390) || (code >= 400 && code < 410) || (code >= 1060 && code <= 1070)) value = bytes(2, () => file.readInt16LE(at));
    else if ((code >= 90 && code < 100) || (code >= 420 && code < 430) || (code >= 440 && code < 460) || code === 1071) value = bytes(4, () => file.readInt32LE(at));
    else if (code >= 160 && code < 170) value = bytes(8, () => file.readBigInt64LE(at));
    else if (code >= 290 && code < 300) value = bytes(1, () => file.readUInt8(at));
    else if ((code >= 310 && code < 320) || code === 1004) { at += 1 + file[at]!; value = ''; }
    else {
      const end = file.indexOf(0, at);
      if (end < 0) return;
      const part = file.subarray(at, end);
      value = part.toString('utf8');
      if (value.includes('�')) value = iconv.decode(part, 'win1252');
      at = end + 1;
    }
    if (!pair(code, value)) return;
  }
}

// ---- Points and turns

type Point = [number, number, number];
/** Three directions and a place: where x, y and z go, and where the origin goes. */
type Matrix = [Point, Point, Point, Point];
const SAME: Matrix = [[1, 0, 0], [0, 1, 0], [0, 0, 1], [0, 0, 0]];
const move = ([X, Y, Z, T]: Matrix, [x, y, z]: Point): Point => [X[0] * x + Y[0] * y + Z[0] * z + T[0], X[1] * x + Y[1] * y + Z[1] * z + T[1], X[2] * x + Y[2] * y + Z[2] * z + T[2]];
const turn = (m: Matrix, p: Point): Point => { const a = move(m, p); return [a[0] - m[3][0], a[1] - m[3][1], a[2] - m[3][2]]; };
/** First `b`, then `a`. */
const join = (a: Matrix, b: Matrix): Matrix => [turn(a, b[0]), turn(a, b[1]), turn(a, b[2]), move(a, b[3])];
const shift = (x: number, y: number, z = 0): Matrix => [SAME[0], SAME[1], SAME[2], [x, y, z]];
const scale = (x: number, y = x, z = x): Matrix => [[x, 0, 0], [0, y, 0], [0, 0, z], [0, 0, 0]];
const rotate = (degrees: number): Matrix => { const a = degrees * RAD; return [[Math.cos(a), Math.sin(a), 0], [-Math.sin(a), Math.cos(a), 0], [0, 0, 1], [0, 0, 0]]; };
const RAD = Math.PI / 180;
const cross = (a: Point, b: Point): Point => [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]];
const unit = (p: Point): Point => { const l = Math.hypot(...p) || 1; return [p[0] / l, p[1] / l, p[2] / l]; };

/** AutoCAD's rule for which way x and y go on a plane, from the direction that the plane faces. */
function axes(towards: Point): Matrix {
  const z = unit(towards);
  const x = unit(Math.abs(z[0]) < 1 / 64 && Math.abs(z[1]) < 1 / 64 ? cross([0, 1, 0], z) : cross([0, 0, 1], z));
  return [x, unit(cross(z, x)), z, [0, 0, 0]];
}
function planeOf(e: Entity): Matrix {
  const towards = point(e, 210, [0, 0, 1]);
  return (towards[0] === 0 && towards[1] === 0 && towards[2] >= 0) || !Math.hypot(...towards) ? SAME : axes(towards);
}

// ---- Lines, as steps: 0 goes to a point, 1 draws a line to it, and 2 a curve, by way of two others.

type Steps = number[];
const lines = (all: Point[], closed = false): Steps => { const s = all.flatMap((p, i) => [i ? 1 : 0, ...p]); return closed && all.length > 2 ? [...s, 1, ...all[0]!] : s; };

/** Part of a circle or an ellipse, from its middle and two directions. A curve can't make more than a quarter of it well. */
function arc(middle: Point, x: Point, y: Point, from: number, to: number, start = true): Steps {
  const parts = Math.max(1, Math.ceil(Math.abs(to - from) / (Math.PI / 2) - 1e-9));
  const step = (to - from) / parts;
  const pull = (4 / 3) * Math.tan(step / 4);
  const at = (c: number, s: number): Point => [middle[0] + x[0] * c + y[0] * s, middle[1] + x[1] * c + y[1] * s, middle[2] + x[2] * c + y[2] * s];
  const out: Steps = start ? [0, ...at(Math.cos(from), Math.sin(from))] : [];
  for (let i = 0; i < parts; i++) {
    const [a, b] = [from + i * step, from + (i + 1) * step];
    const [ca, sa, cb, sb] = [Math.cos(a), Math.sin(a), Math.cos(b), Math.sin(b)];
    out.push(2, ...at(ca - pull * sa, sa + pull * ca), ...at(cb + pull * sb, sb - pull * cb), ...at(cb, sb));
  }
  return out;
}
/** Around in the usual direction, so the end comes after the start. */
const after = (from: number, to: number) => { const turn = (((to - from) % (2 * Math.PI)) + 2 * Math.PI) % (2 * Math.PI); return from + (turn <= 1e-9 ? 2 * Math.PI : turn); };
const circle = (c: Point, r: number, from = 0, to = 2 * Math.PI) => arc(c, [r, 0, 0], [0, r, 0], from, to);

/** A line through points, where a "bulge" makes the way to the next one part of a circle. */
function bulged(corners: { at: Point; bulge: number }[], closed: boolean): Steps {
  if (!corners.length) return [];
  const out: Steps = [0, ...corners[0]!.at];
  for (let i = 0; i < corners.length - (closed ? 0 : 1); i++) {
    const { at: a, bulge } = corners[i]!;
    const b = corners[(i + 1) % corners.length]!.at;
    const [dx, dy] = [b[0] - a[0], b[1] - a[1]];
    if (!bulge || !(dx || dy)) { out.push(1, ...b); continue; }
    const h = (1 / bulge - bulge) / 4; // From the middle of the straight line to the middle of the circle, in lengths of that line.
    const c: Point = [(a[0] + b[0]) / 2 - dy * h, (a[1] + b[1]) / 2 + dx * h, a[2]];
    const from = Math.atan2(a[1] - c[1], a[0] - c[0]);
    const r = Math.hypot(a[0] - c[0], a[1] - c[1]);
    out.push(...arc(c, [r, 0, 0], [0, r, 0], from, from + 4 * Math.atan(bulge), false));
  }
  return out;
}

function spline(degree: number, knots: number[], controls: Point[], weights: number[]): Point[] {
  const n = controls.length;
  const p = Math.min(degree || 3, n - 1);
  if (p < 1) return controls;
  if (knots.length !== n + p + 1) knots = Array.from({ length: n + p + 1 }, (_, i) => (i <= p ? 0 : i >= n ? n - p : i - p));
  const [start, end] = [knots[p]!, knots[n]!];
  const count = Math.min(2000, Math.max(24, (n - p) * 8));
  const out: Point[] = [];
  let span = p;
  for (let i = 0; i <= count; i++) {
    const t = i === count ? end : start + ((end - start) * i) / count;
    while (span < n - 1 && t >= knots[span + 1]!) span++;
    const d = Array.from({ length: p + 1 }, (_, j) => { const k = span - p + j; const w = weights[k] || 1; const c = controls[k]!; return [c[0] * w, c[1] * w, c[2] * w, w]; });
    for (let r = 1; r <= p; r++) {
      for (let j = p; j >= r; j--) {
        const [low, high] = [knots[span - p + j]!, knots[span + 1 + j - r]!];
        const a = high > low ? (t - low) / (high - low) : 0;
        for (let k = 0; k < 4; k++) d[j]![k] = d[j - 1]![k]! * (1 - a) + d[j]![k]! * a;
      }
    }
    const [x, y, z, w] = d[p]! as [number, number, number, number];
    out.push([x / (w || 1), y / (w || 1), z / (w || 1)]);
  }
  return out;
}

/** A smooth line through points, for the few splines that come without anything better. */
const through = (fit: Point[]): Steps => {
  if (fit.length < 3) return lines(fit);
  const out: Steps = [0, ...fit[0]!];
  for (let i = 0; i < fit.length - 1; i++) {
    const [a, b, c, d] = [fit[i - 1] ?? fit[i]!, fit[i]!, fit[i + 1]!, fit[i + 2] ?? fit[i + 1]!];
    out.push(2, ...[0, 1, 2].map((k) => b[k]! + (c[k]! - a[k]!) / 6), ...[0, 1, 2].map((k) => c[k]! - (d[k]! - b[k]!) / 6), ...c);
  }
  return out;
};

/** Curves as short straight lines, for what needs to be cut up. Flat: x, y, x, y. */
function flatten(steps: Steps): number[][] {
  const out: number[][] = [];
  let line: number[] = [];
  for (let i = 0; i < steps.length;) {
    if (steps[i] === 2) {
      const [x0, y0] = [line.at(-2)!, line.at(-1)!];
      const [x1, y1, , x2, y2, , x3, y3] = steps.slice(i + 1, i + 10) as [number, number, number, number, number, number, number, number, number];
      for (let k = 1; k <= 12; k++) { const t = k / 12; const u = 1 - t; const [a, b, c, d] = [u * u * u, 3 * u * u * t, 3 * u * t * t, t * t * t]; line.push(a * x0 + b * x1 + c * x2 + d * x3, a * y0 + b * y1 + c * y2 + d * y3); }
      i += 10;
    } else {
      if (steps[i] === 0) out.push(line = []);
      line.push(steps[i + 1]!, steps[i + 2]!);
      i += 4;
    }
  }
  return out;
}

// ---- What's on a sheet

interface Path { color: string; width: number; fill?: number; steps: number[] }
interface Words { color: string; words: string; at: number[]; anchor: string; length?: number }
type Shape = Path | Words | { window: number[] } | 'end';
type Box = [number, number, number, number];

class Sheet {
  shapes: Shape[] = [];
  texts = new Set<string>();
  bounds: Box = [Infinity, Infinity, -Infinity, -Infinity];
  full = false;
  /** Types of things that aren't drawn here. */
  missing = new Set<string>();
  steps = 0;
  numbers = 0;
  #window: Box | undefined;
  #points: number[] = [];

  /** Whether there's room for more. */
  more(n = 1) { this.steps += n; return !(this.full ||= this.steps > STEPS || this.numbers > NUMBERS); }

  grow(x: number, y: number) {
    if (!Number.isFinite(x + y)) return;
    const b = this.bounds;
    if (x < b[0]) b[0] = x;
    if (y < b[1]) b[1] = y;
    if (x > b[2]) b[2] = x;
    if (y > b[3]) b[3] = y;
  }

  /** What's drawn next is only seen through this part of the sheet. */
  open(box: Box) { this.#window = box; this.shapes.push({ window: box }); }
  close() { this.#window = undefined; this.shapes.push('end'); }

  /** Whether any of these points could be seen. */
  #seen(list: number[], isPoint = false) {
    const box: Box = [Infinity, Infinity, -Infinity, -Infinity];
    for (let i = 0; i < list.length; i += 2) {
      const [x, y] = [list[i]!, list[i + 1]!];
      if (!Number.isFinite(x + y)) return false;
      if (x < box[0]) box[0] = x;
      if (y < box[1]) box[1] = y;
      if (x > box[2]) box[2] = x;
      if (y > box[3]) box[3] = y;
    }
    const w = this.#window;
    if (w && !(box[0] <= w[2] && box[2] >= w[0] && box[1] <= w[3] && box[3] >= w[1])) return false;
    if (isPoint) return true; // People leave those lying around, far from what they drew.
    this.grow(w ? Math.max(box[0], w[0]) : box[0], w ? Math.max(box[1], w[1]) : box[1]);
    this.grow(w ? Math.min(box[2], w[2]) : box[2], w ? Math.min(box[3], w[3]) : box[3]);
    return true;
  }

  /** Steps in three dimensions become steps on the sheet. */
  path(steps: Steps, m: Matrix, color: string, { width = 1, fill, dash }: { width?: number; fill?: number; dash?: number[] } = {}) {
    if (steps.length < 4 || !this.more()) return;
    const flat: number[] = [];
    const every: number[] = [];
    for (let i = 0; i < steps.length;) {
      const kind = steps[i]!;
      flat.push(kind);
      for (let k = 0; k < (kind === 2 ? 3 : 1); k++) { const [x, y] = move(m, [steps[i + 1 + k * 3]!, steps[i + 2 + k * 3]!, steps[i + 3 + k * 3]!]); flat.push(x, y); every.push(x, y); }
      i += kind === 2 ? 10 : 4;
    }
    const isPoint = every.length === 4 && every[0] === every[2] && every[1] === every[3];
    if (!this.#seen(every, isPoint)) return;
    if (isPoint) this.#points.push(every[0]!, every[1]!);
    this.#add(dash ? dashed(steps, m, dash) ?? flat : flat, color, width, fill);
  }

  #add(flat: number[], color: string, width: number, fill?: number) {
    this.numbers += flat.length;
    const last = this.shapes.at(-1);
    // Lines that look the same go together, which makes the file a lot smaller.
    if (fill === undefined && last && typeof last === 'object' && 'steps' in last && last.fill === undefined && last.color === color && last.width === width && last.steps.length < 50_000) for (const n of flat) last.steps.push(n);
    else this.shapes.push({ color, width, fill, steps: flat });
  }

  /** `at` is where a letter one unit high goes: x along the line, y up. `length` is how long it has to be, in the same unit. */
  text(words: string, at: Matrix, color: string, anchor: 'start' | 'middle' | 'end' = 'start', length?: number) {
    if (!words.trim() || !this.more(5)) return;
    const long = length ?? longOf(words);
    const from = anchor === 'start' ? 0 : anchor === 'middle' ? -long / 2 : -long;
    const corners = ([[from, 0, 0], [from + long, 0, 0], [from, 1, 0], [from + long, 1, 0]] as Point[]).flatMap((p) => move(at, p).slice(0, 2));
    if (!this.#seen(corners)) return;
    this.numbers += 20 + words.length;
    this.shapes.push({ words, color, anchor, length, at: [at[0][0], at[0][1], at[1][0], at[1][1], at[3][0], at[3][1]] });
  }

  toSvg(): string {
    if (!Number.isFinite(this.bounds[0])) for (let i = 0; i < this.#points.length; i += 2) this.grow(this.#points[i]!, this.#points[i + 1]!);
    let [x0, y0, x1, y1] = this.bounds;
    if (!Number.isFinite(x0)) [x0, y0, x1, y1] = [0, 0, 1, 1];
    const size = Math.max(x1 - x0, y1 - y0) || 1;
    // Whole numbers are small and fine enough: that's 80 steps for each dot on a wide screen.
    const k = 100_000 / size;
    const edge = 2000;
    const [w, h] = [Math.round((x1 - x0) * k) + 2 * edge, Math.round((y1 - y0) * k) + 2 * edge];
    const X = (x: number) => Math.round((x - x0) * k) + edge;
    const Y = (y: number) => Math.round((y1 - y) * k) + edge;
    const out: string[] = [`<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 ${w} ${h}" width="${w / 100}" height="${h / 100}"><style>path{fill:none;stroke-width:1;stroke-linecap:round;stroke-linejoin:round;vector-effect:non-scaling-stroke}.f{fill-rule:evenodd;stroke:none}text{font:100px Arial,Helvetica,"Liberation Sans",sans-serif;white-space:pre}</style><path class="f" fill="#fff" style="fill:#fff" d="M0 0H${w}V${h}H0z"/>`];
    let windows = 0;
    for (const s of this.shapes) {
      if (s === 'end') out.push('</g>');
      else if ('window' in s) {
        const [a, b, c, d] = s.window as Box;
        out.push(`<clipPath id="w${++windows}"><path d="M${X(a)} ${Y(d)}H${X(c)}V${Y(b)}H${X(a)}z"/></clipPath><g clip-path="url(#w${windows})">`);
      } else if ('words' in s) {
        const f = (k * CAP) / 100;
        const [a, b, c, d, e, g] = s.at as [number, number, number, number, number, number];
        const small = (n: number) => (Math.abs(n) < 1e-6 ? 0 : Number(n.toPrecision(5)));
        out.push(`<text transform="matrix(${small(a * f)} ${small(-b * f)} ${small(-c * f)} ${small(d * f)} ${X(e)} ${Y(g)})" fill="${s.color}"${s.anchor === 'start' ? '' : ` text-anchor="${s.anchor}"`}${s.length ? ` textLength="${small(s.length * 100 / CAP)}" lengthAdjust="spacingAndGlyphs"` : ''}>${escape(s.words)}</text>`);
      } else {
        // Each point from the one before it, which takes half the room.
        const d: string[] = [];
        let [px, py] = [0, 0];
        let last = -1;
        for (let i = 0; i < s.steps.length;) {
          const kind = s.steps[i++]!;
          const [ox, oy] = [px, py];
          let part = kind === 0 ? 'M' : kind === last ? '' : kind === 1 ? 'l' : 'c';
          for (let n = kind === 2 ? 3 : 1; n; n--) {
            px = X(s.steps[i++]!);
            py = Y(s.steps[i++]!);
            const [dx, dy] = kind === 0 ? [px, py] : [px - ox, py - oy];
            part += `${/\d$/.test(part) || (part === '' && dx >= 0) ? (dx < 0 ? '' : ' ') : ''}${dx}${dy < 0 ? '' : ' '}${dy}`;
          }
          last = kind;
          d.push(part);
        }
        out.push(s.fill === undefined ? `<path stroke="${s.color}"${s.width === 1 ? '' : s.width > 0 ? ` style="stroke-width:${s.width}"` : ` style="stroke-width:${Math.max(1, Math.round(-s.width * k))};vector-effect:none;stroke-linecap:butt"`} d="${d.join('')}"/>`
          : `<path class="f" style="fill:${s.color}${s.fill < 1 ? `;opacity:${s.fill}` : ''}" d="${d.join('')}"/>`);
      }
    }
    return `${out.join('\n')}</svg>`;
  }
}

/** How much larger letters are than the capitals, which is what CAD measures. */
const CAP = 1 / 0.716;
/** Roughly how long a line of text is, in heights of a capital. */
const longOf = (words: string) => { let n = 0; for (const c of words) n += /[iljtfrI.,:;'|!()[\] ]/.test(c) ? 0.3 : /[mwMW@%—]/.test(c) ? 0.87 : /[A-Z]/.test(c) ? 0.68 : c >= '⺀' ? 1 : 0.55; return n * CAP; };

/** Dashes are drawn one by one, so that they keep their length on the paper. Nothing if there would be too many to see. */
function dashed(steps: Steps, m: Matrix, dash: number[]): number[] | undefined {
  const around = dash.reduce((a, b) => a + Math.abs(b), 0);
  if (!(around > 0)) return undefined;
  const moved: Steps = [];
  for (let i = 0; i < steps.length;) { const kind = steps[i]!; moved.push(kind); for (let k = 0; k < (kind === 2 ? 3 : 1); k++) moved.push(...move(m, [steps[i + 1 + k * 3]!, steps[i + 2 + k * 3]!, steps[i + 3 + k * 3]!])); i += kind === 2 ? 10 : 4; }
  const all = flatten(moved);
  let length = 0;
  for (const l of all) for (let i = 2; i < l.length; i += 2) length += Math.hypot(l[i]! - l[i - 2]!, l[i + 1]! - l[i - 1]!);
  if (!(length / around < 2000) || length < around / 2) return undefined;
  const out: number[] = [];
  for (const l of all) {
    let part = 0;
    let left = Math.abs(dash[0]!);
    out.push(0, l[0]!, l[1]!);
    for (let i = 2; i < l.length; i += 2) {
      let [x, y] = [l[i - 2]!, l[i - 1]!];
      const [tx, ty] = [l[i]!, l[i + 1]!];
      let rest = Math.hypot(tx - x, ty - y);
      while (rest > 0) {
        const step = Math.min(rest, left);
        x += ((tx - x) * step) / rest;
        y += ((ty - y) * step) / rest;
        out.push(dash[part]! < 0 ? 0 : 1, x, y);
        rest -= step;
        left -= step;
        if (left <= 1e-9) { part = (part + 1) % dash.length; left = Math.abs(dash[part]!); if (dash[part] === 0) { out.push(0, x, y, 1, x, y); part = (part + 1) % dash.length; left = Math.abs(dash[part]!); } }
        if (step <= 0 && left <= 0) break;
      }
    }
  }
  return out;
}

// ---- Colors, layers and line types

const PALE: Record<number, string> = { 1: '#ff0000', 2: '#ffff00', 3: '#00ff00', 4: '#00ffff', 5: '#0000ff', 6: '#ff00ff', 7: '#000000', 8: '#808080', 9: '#c0c0c0', 250: '#333333', 251: '#5b5b5b', 252: '#848484', 253: '#adadad', 254: '#d6d6d6', 255: '#ffffff' };
/** AutoCAD's 255 colors: 24 around the circle, each in five shades that can be pale. */
function numbered(n: number): string {
  if (PALE[n]) return PALE[n];
  if (n < 10 || n > 249) return '#000000';
  const hue = (Math.floor(n / 10) - 1) / 4;
  const bright = [255, 165, 127, 76, 38][Math.floor((n % 10) / 2)]!;
  const low = n % 2 ? 0.5 : 0;
  return hex([5, 3, 1].map((o) => { const k = (o + hue) % 6; return bright * (1 - (1 - low) * Math.max(0, Math.min(1, k, 4 - k))); }));
}
const hex = (rgb: number[]) => `#${rgb.map((c) => Math.round(c).toString(16).padStart(2, '0')).join('')}`;
/** Drawings are made on black, where yellow is easy to see. On white, the light colors are made darker. */
function onWhite(color: string): string {
  const rgb = [1, 3, 5].map((i) => parseInt(color.slice(i, i + 2), 16));
  const light = (rgb[0]! * 0.3 + rgb[1]! * 0.59 + rgb[2]! * 0.11) / 255;
  return light <= 0.5 ? color : light > 0.98 ? '#000000' : hex(rgb.map((c) => (c * 0.5) / light));
}

interface Layer { color: string; width: number; dash?: number[]; off: boolean; frozen: boolean; handle: string }
interface Look { color: string; width: number; dash?: number[]; layer: string }

const widthOf = (hundredths: number) => (hundredths <= 30 ? 1 : hundredths <= 40 ? 1.5 : hundredths <= 60 ? 2 : hundredths <= 90 ? 3 : 4);
const colorIn = (e: Entity) => (e.codes.includes(420) ? hex([16, 8, 0].map((s) => (num(e, 420) >> s) & 255)) : undefined);

const lineTypes = (dxf: File) => new Map(dxf.tables.filter((e) => e.type === 'LTYPE').map((e) => [str(e, 2).toUpperCase(), all(e, 49).map(Number)]));
function layersOf(dxf: File): Map<string, Layer> {
  const types = lineTypes(dxf);
  return new Map(dxf.tables.filter((e) => e.type === 'LAYER').map((e) => [str(e, 2), {
    color: colorIn(e) ?? numbered(Math.abs(num(e, 62, 7))), width: widthOf(num(e, 370, 25)), dash: patternOf(types.get(str(e, 6).toUpperCase())),
    off: num(e, 62, 7) < 0, frozen: !!(num(e, 70) & 1), handle: str(e, 5),
  }]));
}
const patternOf = (dash?: number[]) => (dash?.length && dash.some((d) => d < 0) && dash.some((d) => d >= 0) ? dash : undefined);

// ---- Drawing

function draw(dxf: File, entities: Entity[]): Sheet {
  const sheet = new Sheet();
  const layers = layersOf(dxf);
  const types = lineTypes(dxf);
  const lineScale = Number(dxf.header.get('$LTSCALE') ?? 1) || 1;
  const arrow = (Number(dxf.header.get('$DIMASZ') ?? 0.18) || 0.18) * (Number(dxf.header.get('$DIMSCALE') ?? 1) || 1);
  let hidden = new Set<string>();

  const drawAll = (list: Entity[], m: Matrix, from: Look | undefined, depth: number) => { for (const e of list) { if (!sheet.more()) return; one(e, m, from, depth); } };

  function one(e: Entity, m: Matrix, from: Look | undefined, depth: number) {
    if (num(e, 60) === 1) return;
    const own = str(e, 8, '0');
    const name = own === '0' && from ? from.layer : own;
    const layer = layers.get(name);
    if (layer && (layer.frozen || hidden.has(layer.handle) || (layer.off && e.type !== 'INSERT'))) return;
    const number = num(e, 62, 256);
    const raw = colorIn(e) ?? (number === 0 ? from?.color ?? '#000000' : number === 256 ? layer?.color ?? '#000000' : numbered(Math.abs(number)));
    const color = onWhite(raw);
    const weight = num(e, 370, -1);
    const width = weight >= 0 ? widthOf(weight) : weight === -2 ? from?.width ?? 1 : layer?.width ?? 1;
    const type = str(e, 6, 'BYLAYER').toUpperCase();
    const pattern = type === 'BYLAYER' ? layer?.dash : type === 'BYBLOCK' ? from?.dash : patternOf(types.get(type));
    const dash = pattern?.map((d) => d * lineScale * num(e, 48, 1));
    const line = (steps: Steps, at = m) => sheet.path(steps, at, color, { width, dash });
    const plane = () => join(m, planeOf(e));

    switch (e.type) {
      case 'LINE': return line(lines([point(e, 10), point(e, 11)]));
      case 'POINT': return line([0, ...point(e, 10), 1, ...point(e, 10)]);
      case 'CIRCLE': return line(circle(point(e, 10), num(e, 40)), plane());
      case 'ARC': { const a = num(e, 50) * RAD; return line(circle(point(e, 10), num(e, 40), a, after(a, num(e, 51) * RAD)), plane()); }
      case 'ELLIPSE': {
        const long = point(e, 11);
        const up = unit(point(e, 210, [0, 0, 1]));
        const ratio = num(e, 40, 1);
        const a = num(e, 41);
        return line(arc(point(e, 10), long, cross(up, long).map((v) => v * ratio) as Point, a, after(a, num(e, 42, 2 * Math.PI))));
      }
      case 'LWPOLYLINE': {
        const z = num(e, 38);
        const corners = [...points(e, 10)].map(({ at, from, to }) => { const get = (c: number) => { const i = e.codes.indexOf(c, from); return i < 0 || i >= to ? 0 : Number(e.values[i]) || 0; }; return { at: [at[0], at[1], z] as Point, bulge: get(42), wide: [get(40), get(41)] as [number, number] }; });
        return polyline(corners, !!(num(e, 70) & 1), num(e, 43));
      }
      case 'POLYLINE': {
        const flags = num(e, 70);
        const corners = e.children.map((v) => ({ at: point(v, 10), bulge: num(v, 42), wide: [num(v, 40, num(e, 40)), num(v, 41, num(e, 41))] as [number, number], flags: num(v, 70), v }));
        if (flags & 64) { // Faces, each a list of corners by number. A number below zero is an edge that isn't shown.
          const places = corners.filter((c) => c.flags & 64);
          for (const { v } of corners.filter((c) => (c.flags & 192) === 128)) {
            const round = [71, 72, 73, 74].map((c) => num(v, c)).filter(Boolean);
            round.forEach((n, i) => { const [a, b] = [places[Math.abs(n) - 1], places[Math.abs(round[(i + 1) % round.length]!) - 1]]; if (n > 0 && a && b) line(lines([a.at, b.at])); });
          }
          return;
        }
        if (flags & 16) {
          const [rows, columns] = [num(e, 71), num(e, 72)];
          const at = (r: number, c: number) => corners[r * columns + c]?.at;
          for (let r = 0; r < rows && sheet.more(); r++) line(lines(Array.from({ length: columns }, (_, c) => at(r, c)!).filter(Boolean), !!(flags & 32)));
          for (let c = 0; c < columns && sheet.more(); c++) line(lines(Array.from({ length: rows }, (_, r) => at(r, c)!).filter(Boolean), !!(flags & 1)));
          return;
        }
        const seen = corners.filter((c) => !(c.flags & 16)); // Those only pull at a curve.
        return flags & 8 ? line(lines(seen.map((c) => c.at), !!(flags & 1))) : polyline(seen, !!(flags & 1), 0);
      }
      case 'SPLINE': {
        const controls = [...points(e, 10)].map((p) => p.at);
        return line(controls.length > 1 ? lines(spline(num(e, 71), all(e, 40).map(Number), controls, all(e, 41).map(Number))) : through([...points(e, 11)].map((p) => p.at)));
      }
      case 'HELIX': return line(lines(spline(num(e, 71), all(e, 40).map(Number), [...points(e, 10)].map((p) => p.at), [])));
      case 'SOLID': case 'TRACE': {
        const [a, b, c] = [point(e, 10), point(e, 11), point(e, 12)];
        return sheet.path(lines([a, b, point(e, 13, c), c], true), plane(), color, { fill: 1 });
      }
      case '3DFACE': {
        const round = [10, 11, 12].map((c) => point(e, c));
        round.push(point(e, 13, round[2]));
        for (let i = 0; i < 4; i++) if (!(num(e, 70) & (1 << i))) line(lines([round[i]!, round[(i + 1) % 4]!]));
        return;
      }
      case 'LEADER': {
        const path = [...points(e, 10)].map((p) => p.at);
        if (num(e, 71, 1) && path.length > 1) head(path[0]!, path[1]!, arrow);
        return line(num(e, 72) ? through(path) : lines(path));
      }
      case 'MLINE': return mline();
      case 'HATCH': case 'MPOLYGON': return hatch();
      case 'WIPEOUT': case 'IMAGE': {
        const [at, u, v] = [point(e, 10), point(e, 11), point(e, 12)];
        const [w, h] = [num(e, 13, 1), num(e, 23, 1)];
        let corners = [...points(e, 14)].map(({ at: [x, y] }) => [x + 0.5, y + 0.5]);
        if (corners.length === 2) { const [[a, b], [c, d]] = corners as [[number, number], [number, number]]; corners = [[a, b], [c, b], [c, d], [a, d]]; }
        if (!corners.length) corners = [[0, 0], [w, 0], [w, h], [0, h]];
        const outline = lines(corners.map(([x, y]) => [0, 1, 2].map((k) => at[k]! + u[k]! * x! + v[k]! * (h - y!)) as Point), true);
        return e.type === 'IMAGE' ? line(outline) : sheet.path(outline, m, '#ffffff', { fill: 1 });
      }
      case 'TEXT': case 'ATTRIB': return words();
      case 'ATTDEF': return depth ? undefined : words();
      case 'MTEXT': return paragraph(str(e, 1), all(e, 3), point(e, 10), num(e, 40, 1), num(e, 71, 1), num(e, 41), num(e, 44, 1), e.codes.includes(11) ? point(e, 11) : undefined, num(e, 50));
      case 'TOLERANCE': return tolerance();
      case 'MULTILEADER': case 'MLEADER': return multileader();
      case 'DIMENSION': case 'ARC_DIMENSION': case 'LARGE_RADIAL_DIMENSION': {
        const block = dxf.blocks.get(str(e, 2).toUpperCase());
        if (block && depth < 20) drawAll(block.entities, m, { color: raw, width, dash: pattern, layer: name }, depth + 1);
        return;
      }
      case 'INSERT': case 'ACAD_TABLE': return insert();
      case 'VIEWPORT': return depth ? undefined : window();
      default: if (!UNSEEN.has(e.type)) sheet.missing.add(e.type);
    }

    function polyline(corners: { at: Point; bulge: number; wide: [number, number] }[], closed: boolean, wide: number) {
      const at = plane();
      const broad = wide || corners[0]?.wide[0] || 0;
      if (!wide && corners.some((c) => c.wide[0] !== broad || c.wide[1] !== broad)) { // Each part has a width of its own, or gets wider: many arrows are made like that.
        for (let i = 0; i < corners.length - (closed ? 0 : 1) && sheet.more(); i++) {
          const { at: a, bulge, wide: [from, to] } = corners[i]!;
          const b = corners[(i + 1) % corners.length]!.at;
          if (!from && !to) { sheet.path(bulged([{ at: a, bulge }, { at: b, bulge: 0 }], false), at, color, { width, dash }); continue; }
          const way = flatten(bulged([{ at: a, bulge }, { at: b, bulge: 0 }], false))[0]!;
          const sides: [Point[], Point[]] = [[], []];
          for (let p = 0; p < way.length; p += 2) {
            const [x0, y0, x1, y1] = p + 3 < way.length ? way.slice(p, p + 4) : way.slice(p - 2, p + 2);
            const [dx, dy] = unit([x1! - x0!, y1! - y0!, 0]);
            const half = (from + ((to - from) * p) / (way.length - 2)) / 2;
            sides[0].push([way[p]! - dy * half, way[p + 1]! + dx * half, a[2]]);
            sides[1].unshift([way[p]! + dy * half, way[p + 1]! - dx * half, a[2]]);
          }
          sheet.path(lines([...sides[0], ...sides[1]], true), at, color, { fill: 1 });
        }
        return;
      }
      sheet.path(bulged(corners, closed), at, color, broad > 0 ? { width: -broad * Math.sqrt(Math.abs(at[0][0] * at[1][1] - at[0][1] * at[1][0]) || 1), dash } : { width, dash });
    }

    function head(tip: Point, next: Point, size: number) {
      const [dx, dy] = unit([next[0] - tip[0], next[1] - tip[1], 0]);
      if (!(dx || dy) || Math.hypot(next[0] - tip[0], next[1] - tip[1]) < size) return;
      const at = (along: number, side: number): Point => [tip[0] + dx * along - dy * side, tip[1] + dy * along + dx * side, tip[2]];
      sheet.path(lines([tip, at(size, size / 6), at(size, -size / 6)], true), m, color, { fill: 1 });
    }

    function insert() {
      const block = dxf.blocks.get(str(e, 2).toUpperCase());
      if (block && depth < 20) {
        const [ix, iy, iz] = point(e, 10);
        const [bx, by, bz] = point(block.record, 10);
        const size = scale(num(e, 41, 1) || 1, num(e, 42, 1) || 1, num(e, 43, 1) || 1);
        const [columns, rows] = e.type === 'INSERT' ? [Math.max(1, num(e, 70, 1)), Math.max(1, num(e, 71, 1))] : [1, 1];
        const placed = join(plane(), join(shift(ix, iy, iz), rotate(num(e, 50))));
        for (let r = 0; r < rows; r++) {
          for (let c = 0; c < columns && sheet.more(); c++) {
            drawAll(block.entities, join(placed, join(shift(c * num(e, 44), r * num(e, 45)), join(size, shift(-bx, -by, -bz)))), { color: raw, width, dash: pattern, layer: name }, depth + 1);
          }
        }
      }
      drawAll(e.children, m, { color: raw, width, dash: pattern, layer: name }, depth + 1);
    }

    function window() {
      if (!isWindow(e)) return;
      const [cx, cy] = point(e, 10);
      const [w, h] = [num(e, 40), num(e, 41)];
      const tall = num(e, 45);
      if (!(w > 0 && h > 0 && tall > 0)) return;
      const [vx, vy] = point(e, 12);
      const target = point(e, 17);
      const [x, y, z] = axes(point(e, 16, [0, 0, 1]));
      const view: Matrix = [[x[0], y[0], z[0]], [x[1], y[1], z[1]], [x[2], y[2], z[2]], [0, 0, 0]]; // The other way around: from the world to what's seen.
      const at = join(shift(cx, cy), join(scale(h / tall), join(shift(-vx, -vy), join(rotate(num(e, 51)), join(view, shift(-target[0], -target[1], -target[2]))))));
      const before = hidden;
      hidden = new Set([...all(e, 331), ...all(e, 341)]);
      sheet.open([cx - w / 2, cy - h / 2, cx + w / 2, cy + h / 2]);
      drawAll(sheetsOf(dxf)[0]!.entities, at, undefined, 1);
      sheet.close();
      hidden = before;
    }

    function words() {
      if (e.type === 'ATTRIB' && num(e, 70) & 1) return;
      const text = plain(str(e, 1)).join(' ');
      if (!text.trim()) return;
      sheet.texts.add(text.trim());
      let height = num(e, 40, 1) || 1;
      const [across, up] = [num(e, 72), num(e, e.type === 'TEXT' ? 73 : 74)];
      const between = across === 3 || across === 5;
      const [a, b] = [point(e, 10), point(e, 11, point(e, 10))];
      const place = (across || up) && !between ? b : a;
      const angle = between ? Math.atan2(b[1] - a[1], b[0] - a[0]) / RAD : num(e, 50);
      if (across === 3) height = Math.hypot(b[0] - a[0], b[1] - a[1]) / longOf(text) || height; // As high as it needs to be to fit.
      const flags = num(e, 71);
      const lean = Math.tan(num(e, 51) * RAD);
      const own: Matrix = [[height * (num(e, 41, 1) || 1) * (flags & 2 ? -1 : 1), 0, 0], [height * lean, height * (flags & 4 ? -1 : 1), 0], [0, 0, 1], [0, 0, 0]];
      const drop = across === 4 ? -0.5 : [0, 0.25, -0.5, -1][up] ?? 0;
      const length = between ? Math.hypot(b[0] - a[0], b[1] - a[1]) / Math.abs(own[0][0]) : 0;
      sheet.text(text, join(plane(), join(shift(...place), join(rotate(angle), join(own, shift(0, drop))))), color, across === 1 || across === 4 ? 'middle' : across === 2 ? 'end' : 'start', length || undefined);
    }

    function paragraph(last: string, before: string[], at: Point, height: number, corner: number, wide: number, spacing: number, along: Point | undefined, angle: number) {
      const written = plain(before.join('') + last, true);
      const all = written.join('\n').trim();
      if (!all) return;
      sheet.texts.add(all);
      height ||= 1;
      const rows = wide > 0 ? written.flatMap((l) => wrap(l, (wide / height) * 1.05)) : written;
      const gap = (5 / 3) * (spacing || 1);
      const tall = 1 + (rows.length - 1) * gap;
      const top = [tall, tall / 2, 0][Math.floor((corner - 1) / 3)] ?? tall; // How far the first line is above the point.
      const direction = along && Math.hypot(...along) ? Math.atan2(along[1], along[0]) / RAD : angle;
      const placed = join(along ? m : plane(), join(shift(...at), join(rotate(direction), scale(height))));
      rows.forEach((row, i) => sheet.text(row, join(placed, shift(0, (corner <= 3 ? 0 : top) - 1 - i * gap)), color, (['start', 'middle', 'end'] as const)[(corner - 1) % 3] ?? 'start'));
    }

    function multileader() {
      const from = e.values.findIndex((v, i) => e.codes[i] === 300 && v.startsWith('CONTEXT_DATA'));
      if (from < 0) return;
      let to = e.codes.indexOf(301, from);
      if (to < 0) to = e.codes.length;
      const inside: Entity = { type: '', codes: e.codes.slice(from, to), values: e.values.slice(from, to), children: [] };
      const leader = e.values.findIndex((v, i) => i > from && e.codes[i] === 302 && v.startsWith('LEADER'));
      const content: Entity = leader < 0 ? inside : { type: '', codes: e.codes.slice(from, leader), values: e.values.slice(from, leader), children: [] };
      const size = num(content, 140, arrow);
      // The first point of each leader is where its line meets the text.
      let meets: Point | undefined;
      for (let i = leader; i >= 0 && i < to; i++) {
        if (e.codes[i] === 302) meets = undefined;
        if (e.codes[i] === 10 && !meets) meets = [Number(e.values[i]), Number(e.values[i + 1]), 0];
        if (e.codes[i] !== 304) continue;
        const path: Point[] = [];
        for (i++; i < to && e.codes[i] !== 305; i++) if (e.codes[i] === 10) path.push([Number(e.values[i]) || 0, Number(e.values[i + 1]) || 0, 0]);
        if (meets) path.push(meets);
        if (path.length > 1) { head(path[0]!, path[1]!, size); line(lines(path)); }
      }
      const text = content.values.find((_, i) => content.codes[i] === 304);
      if (text) paragraph(text, [], point(content, 12), num(content, 41, 1), num(content, 171, 1), num(content, 43), num(content, 45, 1), point(content, 13, [1, 0, 0]), 0);
    }

    /** How exact a part has to be made: a row of boxes with signs and numbers. */
    function tolerance() {
      const height = (Number(dxf.header.get('$DIMTXT') ?? 0.18) || 0.18) * (Number(dxf.header.get('$DIMSCALE') ?? 1) || 1);
      const along = point(e, 11, [1, 0, 0]);
      const placed = join(plane(), join(shift(...point(e, 10)), join(rotate(Math.atan2(along[1], along[0]) / RAD), scale(height))));
      (all(e, 3).join('') + str(e, 1)).split('^J').forEach((row, r) => {
        const cells = row.replace(/\{\\Fgdt;(.)\}/gi, (_, c) => SIGNS[c.toLowerCase()] ?? '').split('%%v').map((c) => plain(c, true).join(' ').trim()).filter(Boolean);
        if (cells.length) sheet.texts.add(cells.join(' '));
        let x = 0;
        for (const c of cells) {
          const wide = longOf(c) + 1;
          line(lines([[x, -1 - r * 2, 0], [x + wide, -1 - r * 2, 0], [x + wide, 1 - r * 2, 0], [x, 1 - r * 2, 0]], true), placed);
          sheet.text(c, join(placed, shift(x + wide / 2, -0.5 - r * 2)), color, 'middle');
          x += wide;
        }
      });
    }

    function mline() {
      const corners: { at: Point; miter: Point; offsets: number[] }[] = [];
      for (let i = 0; i < e.codes.length; i++) {
        const three = () => [0, 1, 2].map((k) => Number(e.values[i + k]) || 0) as Point;
        if (e.codes[i] === 11) corners.push({ at: three(), miter: [0, 0, 0], offsets: [] });
        else if (e.codes[i] === 13 && corners.length) corners.at(-1)!.miter = three();
        else if (e.codes[i] === 74 && corners.length) corners.at(-1)!.offsets.push(e.codes[i + 1] === 41 ? Number(e.values[i + 1]) || 0 : 0);
      }
      for (let k = 0; k < (corners[0]?.offsets.length ?? 0) && sheet.more(); k++) {
        line(lines(corners.map(({ at, miter, offsets }) => at.map((v, d) => v + miter[d]! * (offsets[k] ?? 0)) as Point), !!(num(e, 71) & 2)));
      }
    }

    function hatch() {
      const z = num(e, 30);
      const loops = edgesOf(e);
      const at = plane();
      const outline = loops.flatMap((l) => { const s: Steps = []; for (let i = 0; i < l.length; i += 2) s.push(i ? 1 : 0, l[i]!, l[i + 1]!, z); return s; });
      const solid = num(e, 70, 1) === 1 || num(e, 450) === 1;
      if (solid) return sheet.path(outline, at, raw === '#000000' && number !== 7 ? color : raw, { fill: num(e, 450) === 1 ? 0.4 : 1 });
      const strokes = patternIn(e, loops, z);
      if (strokes) sheet.path(strokes, at, color, { width: 0.5 });
      else sheet.path(outline, at, color, { fill: 0.15 }); // So fine that it looks gray.
    }
  }

  drawAll(entities, SAME, undefined, 0);
  return sheet;
}

/** The outlines of a filled area, as points: x, y, x, y. */
function edgesOf(e: Entity): number[][] {
  let i = e.codes.indexOf(91);
  if (i < 0) return [];
  /** The next value with this code. */
  const next = (code: number) => { const f = e.codes.indexOf(code, i); if (f < 0) return 0; i = f + 1; return Number(e.values[f]) || 0; };
  const at = (code: number): Point => [next(code), next(code + 10), 0];
  const loops: number[][] = [];
  const count = next(91);
  for (let l = 0; l < count && i < e.codes.length; l++) {
    const flags = next(92);
    let loop: number[] = [];
    if (flags & 2) {
      const curved = next(72);
      next(73);
      const corners = Array.from({ length: Math.min(next(93), e.codes.length) }, () => ({ at: at(10), bulge: curved ? next(42) : 0 }));
      loop = flatten(bulged(corners, true))[0] ?? [];
    } else {
      const edges = next(93);
      for (let k = 0; k < edges && i < e.codes.length; k++) {
        const kind = next(72);
        let part: number[] = [];
        if (kind === 1) part = flatten(lines([at(10), at(11)]))[0]!;
        else if (kind === 2 || kind === 3) {
          const middle = at(10);
          const long = kind === 3 ? at(11) : undefined;
          const size = next(40);
          let [from, to] = [next(50) * RAD, next(51) * RAD];
          const usual = next(73);
          to = after(from, to);
          if (!usual) [from, to] = [-from, -to];
          part = flatten(long ? arc(middle, long, [-long[1] * size, long[0] * size, 0], from, to) : circle(middle, size, from, to))[0]!;
        } else if (kind === 4) {
          const degree = next(94);
          const rational = next(73);
          next(74);
          const [knots, controls] = [next(95), next(96)].map((n) => Math.min(n, e.codes.length)) as [number, number];
          const k1 = Array.from({ length: knots }, () => next(40));
          const weights: number[] = [];
          const c = Array.from({ length: controls }, () => { const p = at(10); if (rational) weights.push(next(42)); return p; });
          part = spline(degree, k1, c, weights).flatMap((p) => [p[0], p[1]]);
        } else break;
        // Edges don't always follow each other in the same direction.
        if (loop.length && part.length > 3) {
          const far = (x: number, y: number) => Math.hypot(x - loop.at(-2)!, y - loop.at(-1)!);
          if (far(part[0]!, part[1]!) > far(part.at(-2)!, part.at(-1)!)) { const back: number[] = []; for (let p = part.length - 2; p >= 0; p -= 2) back.push(part[p]!, part[p + 1]!); part = back; }
        }
        for (const n of part) loop.push(n);
      }
    }
    if (loop.length > 4) loops.push(loop);
  }
  return loops;
}

/** The lines of a hatch, cut off at its outlines. Nothing if there are too many. */
function patternIn(e: Entity, loops: number[][], z: number): Steps | undefined {
  let i = e.codes.indexOf(78);
  if (i < 0 || !loops.length) return undefined;
  const next = (code: number) => { const f = e.codes.indexOf(code, i); if (f < 0) return 0; i = f + 1; return Number(e.values[f]) || 0; };
  const out: Steps = [];
  let budget = 20_000;
  for (let n = Math.min(next(78), 200); n; n--) {
    const angle = next(53) * RAD;
    const [bx, by, ox, oy] = [next(43), next(44), next(45), next(46)];
    const dash = patternOf(Array.from({ length: Math.min(next(79), 50) }, () => next(49)));
    const around = dash?.reduce((a, b) => a + Math.abs(b), 0) ?? 0;
    const [dx, dy] = [Math.cos(angle), Math.sin(angle)];
    const gap = -ox * dy + oy * dx;
    if (Math.abs(gap) < 1e-12) return undefined;
    let [low, high] = [Infinity, -Infinity];
    for (const l of loops) for (let p = 0; p < l.length; p += 2) { const k = (-(l[p]! - bx) * dy + (l[p + 1]! - by) * dx) / gap; low = Math.min(low, k); high = Math.max(high, k); }
    if (!(high - low < 4000)) return undefined;
    // Where every line crosses the outlines, one edge at a time.
    const crossings = new Map<number, number[]>();
    for (const l of loops) {
      for (let p = 0; p < l.length; p += 2) {
        const q = (p + 2) % l.length;
        const [ax, ay, cx, cy] = [l[p]! - bx, l[p + 1]! - by, l[q]! - bx, l[q + 1]! - by];
        const [ka, kc] = [(-ax * dy + ay * dx) / gap, (-cx * dy + cy * dx) / gap];
        const [from, to] = [Math.ceil(Math.min(ka, kc)), Math.max(ka, kc)];
        for (let k = from; k < to; k++) {
          if ((budget -= 0.05) < 0) return undefined;
          const t = (k - ka) / (kc - ka);
          const along = (ax + (cx - ax) * t) * dx + (ay + (cy - ay) * t) * dy;
          const list = crossings.get(k);
          if (list) list.push(along); else crossings.set(k, [along]);
        }
      }
    }
    for (const [k, at] of crossings) {
      at.sort((a, b) => a - b);
      const [sx, sy] = [bx + k * ox, by + k * oy];
      const skew = ox * dx + oy * dy;
      const put = (a: number, b: number) => { budget--; const [p, q] = [a - k * skew, b - k * skew]; out.push(0, sx + dx * p, sy + dy * p, z, 1, sx + dx * q, sy + dy * q, z); };
      for (let p = 0; p + 1 < at.length; p += 2) {
        const [a, b] = [at[p]!, at[p + 1]!];
        if (!dash) { put(a, b); continue; }
        let t = k * skew + Math.floor((a - k * skew) / around) * around;
        while (t < b) {
          for (const d of dash) { const end = t + Math.abs(d); if (d >= 0 && end >= a && t <= b) put(Math.max(a, t), Math.min(b, end)); t = end; }
          if (budget < 0) return undefined;
        }
      }
    }
  }
  return out;
}

// ---- Text

/** What the letters of AutoCAD's font for tolerances look like. */
const SIGNS: Record<string, string> = { a: '∠', b: '⟂', c: '⏥', d: '⌓', e: '○', f: '∥', g: '⌭', h: '↗', i: '⌯', j: '⌖', k: '⌒', l: 'Ⓛ', m: 'Ⓜ', n: 'Ø', p: 'Ⓟ', r: '◎', s: 'Ⓢ', t: '⌰', u: '⏤' };

/** What a text says, without the codes for how it looks. Each line is one. */
export function plain(text: string, codes = false): string[] {
  text = text.replace(/\\U\+([0-9a-f]{4})/gi, (_, h) => String.fromCharCode(parseInt(h, 16))).replace(/%%(\d{3})/g, (_, n) => String.fromCharCode(Number(n)))
    .replace(/%%([a-z%])/gi, (_, c) => ({ c: 'Ø', d: '°', p: '±', '%': '%' } as Record<string, string>)[c.toLowerCase()] ?? '');
  if (codes) {
    text = text.replace(/\\\\|\\\{|\\\}/g, (c) => ({ '\\\\': '', '\\{': '', '\\}': '' })[c]!) // Those three stand for themselves.
      .replace(/\\S([^;]*?);/g, (_, s: string) => s.replace(/\s*[\^#/]\s*/, (c) => (c.trim() === '^' ? ' ' : '/')).trim())
      .replace(/\\[ACcFfHpQTW][^;\\]*;/g, '').replace(/\\[LlOoKk]/g, '').replace(/\\~/g, ' ').replace(/\\[PNX]/g, '\n').replace(/[{}]/g, '')
      .replace(//g, '\\').replace(//g, '{').replace(//g, '}');
  }
  return text.replace(/\^I/g, ' ').replace(/\^[JM]/g, '\n').replace(/[\0-\x08\x0b-\x1f￾￿]/g, '').split('\n');
}

/** Cuts a line where it would become too long. */
function wrap(line: string, long: number): string[] {
  if (longOf(line) <= long) return [line];
  const rows: string[] = [];
  let row = '';
  for (const word of line.split(/(?<=\s)/)) {
    if (row && longOf(row + word.trimEnd()) > long) { rows.push(row.trimEnd()); row = ''; }
    row += word;
  }
  return [...rows, row.trimEnd()];
}
