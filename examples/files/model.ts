// Reads 3D files into triangles, which the page turns around in the browser: see viewer.js. STEP and IGES, from CAD
// programs, are read by OpenCascade. The rest is what people print.
import { createRequire } from 'node:module';
import { Parser } from 'htmlparser2';
import { unzipSync } from 'fflate';
import { readGcode } from './gcode.ts';
import { endingOf } from './kinds.ts';

export interface Part {
  kind: 'mesh' | 'lines' | 'points';
  color?: string;
  /** Curved: look at it as one surface, not as flat pieces. */
  smooth?: boolean;
  /** x, y, z of every corner. Three are a triangle, or two a line, unless there's an index. */
  points: Float32Array;
  index?: Uint32Array;
  /** Red, green and blue of every corner. */
  colors?: Uint8Array;
  /** For what's printed: how many corners there are up to each layer. */
  layers?: number[];
  /** Which of the plates it's on. */
  plate?: number;
}
/** What's printed at once. */
export interface Plate { name: string; facts?: string }
export interface Model {
  parts: Part[];
  plates?: Plate[];
  title?: string;
  facts?: string;
  text: string;
  note?: string;
  legend?: { name: string; color: string }[];
  /** A picture that came with it, for a file that can't be read any further. */
  picture?: Buffer;
}

/** More than this makes a browser slow. */
export const CORNERS = 9_000_000;
/** What a zip file may be when it's unpacked. */
const UNPACKED = 400_000_000;

export async function readModel(name: string, file: Buffer): Promise<Model> {
  const ending = endingOf(name);
  switch (ending) {
    case 'stl': return stl(file);
    case 'obj': return obj(file.toString('utf8'));
    case 'ply': return ply(file);
    case 'off': return off(file.toString('latin1'));
    case 'amf': return amf(file);
    case '3mf': return threeMf(file);
    case 'fcstd': return freeCad(file);
    case 'step': case 'stp': case 'iges': case 'igs': case 'brep': case 'brp': return cad(ending, file);
    default: return readGcode(file);
  }
}

/** Everything the page needs in one piece: how long the description is, the description, and then all the numbers. */
export function pack({ parts, legend, plates }: Model): Buffer {
  const rest: Buffer[] = [];
  let at = 0;
  const put = (a: Float32Array | Uint32Array | Uint8Array | undefined) => {
    if (!a) return undefined;
    const from = at;
    rest.push(Buffer.from(a.buffer, a.byteOffset, a.byteLength), Buffer.alloc((4 - (a.byteLength % 4)) % 4));
    at += Math.ceil(a.byteLength / 4) * 4;
    return [from, a.length];
  };
  const head = JSON.stringify({ size: sizeOf(parts), legend, plates: plates?.map((p, i) => ({ ...p, size: sizeOf(parts.filter((part) => part.plate === i)) })), parts: parts.map(({ points, index, colors, ...part }) => ({ ...part, points: put(points), index: put(index), colors: put(colors) })) });
  const start = Buffer.from(head.padEnd(Math.ceil(Buffer.byteLength(head) / 4) * 4 + head.length - Buffer.byteLength(head)));
  const length = Buffer.alloc(4);
  length.writeUInt32LE(start.length);
  return Buffer.concat([length, start, ...rest]);
}

export function sizeOf(parts: Part[]): { from: number[]; to: number[] } {
  const [from, to] = [[Infinity, Infinity, Infinity], [-Infinity, -Infinity, -Infinity]];
  for (const { points } of parts) for (let i = 0; i < points.length; i++) { const v = points[i]!; const k = i % 3; if (v < from[k]!) from[k] = v; if (v > to[k]!) to[k] = v; }
  return { from, to };
}

export function measured(parts: Part[], unit: string): string {
  const { from, to } = sizeOf(parts);
  return `${to.map((t, i) => Number((t - from[i]!).toPrecision(4)).toLocaleString('en', { maximumFractionDigits: 3 })).join(' × ')}${unit && ` ${unit}`}`;
}

/** What all of them have in common. */
function made(parts: Part[], unit: string | undefined, names: Iterable<string | undefined> = [], more: Partial<Model> & { also?: (string | undefined | false)[] } = {}): Model {
  const { also = [], ...rest } = more;
  parts = parts.filter((p) => p.points.length);
  if (!parts.length) throw new Error('There are no shapes in it');
  for (const { points } of parts) for (let i = 0; i < points.length; i++) if (!Number.isFinite(points[i])) throw new Error('It has a point that isn\'t a number');
  return { ...rest, parts, facts: [unit !== undefined && measured(parts, unit), ...also].filter(Boolean).join(' · '), text: [...new Set([rest.title, rest.text, ...names].filter((n): n is string => !!n?.trim()))].join('\n') };
}

const tooLarge = () => Object.assign(new Error('Too large'), { officeIssue: { code: 'LIMIT' } });

/** A list of numbers that grows. */
class Numbers {
  #all = new Float32Array(3072);
  length = 0;
  push(x: number, y: number, z: number) {
    if (this.length > CORNERS * 3) throw tooLarge();
    if (this.length + 3 > this.#all.length) { const more = new Float32Array(this.#all.length * 2); more.set(this.#all); this.#all = more; }
    this.#all[this.length++] = x;
    this.#all[this.length++] = y;
    this.#all[this.length++] = z;
  }
  done() { return this.#all.slice(0, this.length); }
}

// ---- Files with only a shape in them

function stl(file: Buffer): Model {
  const unit = '(usually mm)'; // The file doesn't say.
  const count = file.length >= 84 ? file.readUInt32LE(80) : 0;
  if (count && file.length >= 84 + count * 50 && !(file.length > 84 + count * 50 + 1000 && /^\s*solid/i.test(file.toString('latin1', 0, 10)))) {
    const points = new Float32Array(count * 9);
    for (let i = 0; i < count; i++) for (let k = 0; k < 9; k++) points[i * 9 + k] = file.readFloatLE(84 + i * 50 + 12 + k * 4);
    return made([{ kind: 'mesh', points }], unit);
  }
  const text = file.toString('latin1');
  if (!/^\s*solid\b/i.test(text)) throw new Error('It isn\'t an STL file');
  const points = new Numbers();
  for (const [, x, y, z] of text.matchAll(/\bvertex\s+(\S+)\s+(\S+)\s+(\S+)/gi)) points.push(Number(x), Number(y), Number(z));
  return made([{ kind: 'mesh', points: points.done() }], unit, [...text.matchAll(/^\s*solid[ \t]+(.+)$/gim)].slice(0, 1000).map((m) => m[1]!.trim()));
}

function obj(text: string): Model {
  const at: number[] = [];
  const points = new Numbers();
  const names = new Set<string>();
  const pick = (word: string) => { const n = parseInt(word, 10); return (n < 0 ? at.length / 3 + n : n - 1) * 3; };
  const put = (i: number) => { if (at[i] === undefined) throw new Error('A face has a corner that isn\'t there'); points.push(at[i]!, at[i + 1]!, at[i + 2]!); };
  for (const [, line] of text.replace(/\\\r?\n/g, ' ').matchAll(/^[ \t]*([vfogl][ \t].*|usemtl .*)$/gm)) {
    const [what, ...words] = line!.trim().split(/\s+/);
    if (what === 'v') at.push(Number(words[0]), Number(words[1]), Number(words[2]));
    else if (what === 'f') { const corners = words.map(pick); for (let i = 2; i < corners.length; i++) { put(corners[0]!); put(corners[i - 1]!); put(corners[i]!); } } else if (what === 'o' || what === 'g' || what === 'usemtl') names.add(words.join(' '));
  }
  return made(points.length ? [{ kind: 'mesh', points: points.done() }] : [{ kind: 'points', points: Float32Array.from(at) }], '', names);
}

function off(text: string): Model {
  const [, sort = '', body] = /^\s*([a-z]*)off([\s\S]*)$/i.exec(text.replace(/#.*/g, '')) ?? [];
  if (body === undefined) throw new Error('It isn\'t an OFF file');
  const words = body.trim().split(/\s+/);
  let i = 0;
  const colored = /c/i.test(sort);
  const [corners, faces] = [Number(words[i]), Number(words[i + 1])];
  i += 3;
  const at: number[] = [];
  const stride = colored ? 7 : 3;
  for (let k = 0; k < corners && i < words.length; k++, i += stride) at.push(Number(words[i]), Number(words[i + 1]), Number(words[i + 2]));
  const points = new Numbers();
  const rows = body.trim().split(/\s*\n\s*/).slice(-faces);
  for (const row of rows) {
    const [n, ...round] = row.split(/\s+/).map(Number);
    for (let k = 2; k < Math.min(n!, round.length); k++) for (const c of [round[0]!, round[k - 1]!, round[k]!]) points.push(at[c * 3]!, at[c * 3 + 1]!, at[c * 3 + 2]!);
  }
  return made([{ kind: 'mesh', points: points.done() }], '');
}

const PLY: Record<string, [number, (b: Buffer, at: number, big: boolean) => number]> = {
  char: [1, (b, i) => b.readInt8(i)], uchar: [1, (b, i) => b.readUInt8(i)], short: [2, (b, i, big) => (big ? b.readInt16BE(i) : b.readInt16LE(i))], ushort: [2, (b, i, big) => (big ? b.readUInt16BE(i) : b.readUInt16LE(i))],
  int: [4, (b, i, big) => (big ? b.readInt32BE(i) : b.readInt32LE(i))], uint: [4, (b, i, big) => (big ? b.readUInt32BE(i) : b.readUInt32LE(i))], float: [4, (b, i, big) => (big ? b.readFloatBE(i) : b.readFloatLE(i))], double: [8, (b, i, big) => (big ? b.readDoubleBE(i) : b.readDoubleLE(i))],
};
Object.assign(PLY, { int8: PLY.char, uint8: PLY.uchar, int16: PLY.short, uint16: PLY.ushort, int32: PLY.int, uint32: PLY.uint, float32: PLY.float, float64: PLY.double });

/** Scans, often with a color for every point, and sometimes only points. */
function ply(file: Buffer): Model {
  const top = /^ply\r?\n[\s\S]*?end_header[ \t]*\r?\n/.exec(file.toString('latin1', 0, 100_000))?.[0];
  if (!top) throw new Error('It isn\'t a PLY file');
  const form = /format\s+(\S+)/.exec(top)?.[1];
  const elements: { name: string; count: number; properties: { name: string; type: string; count?: string }[] }[] = [];
  for (const line of top.split(/\r?\n/)) {
    const w = line.trim().split(/\s+/);
    if (w[0] === 'element') elements.push({ name: w[1]!, count: Number(w[2]), properties: [] });
    else if (w[0] === 'property') elements.at(-1)!.properties.push(w[1] === 'list' ? { count: w[2]!, type: w[3]!, name: w[4]! } : { type: w[1]!, name: w[2]! });
  }
  let at = Buffer.byteLength(top, 'latin1');
  let next: (type: string) => number;
  let row = () => {};
  if (form === 'ascii') { // Each thing is a line, and some have more on it than they should.
    const rows = file.toString('latin1', at).split('\n');
    let [line, i, words]: [number, number, string[]] = [0, 0, []];
    row = () => { do words = (rows[line++] ?? '').trim().split(/\s+/); while (!words[0] && line < rows.length); i = 0; };
    next = () => { if (i >= words.length) throw new Error('It ends too soon'); return Number(words[i++]); };
  } else {
    const big = form === 'binary_big_endian';
    next = (type) => { const [size, get] = PLY[type]!; const v = get(file, at, big); at += size; return v; };
  }
  const corners: number[] = [];
  const paint: number[] = [];
  const points = new Numbers();
  const painted: number[] = [];
  for (const { name, count, properties } of elements) {
    if (!properties.length) continue;
    const isColor = name === 'vertex' && properties.some((p) => /^(diffuse_)?red$/.test(p.name));
    for (let i = 0; i < count; i++) {
      const v: Record<string, number> = {};
      row();
      for (const p of properties) {
        if (!p.count) { const n = next(p.type); if (name === 'vertex') v[p.name] = /^(float|double)/.test(p.type) && /red|green|blue/.test(p.name) ? n * 255 : n; continue; }
        const round = Array.from({ length: Math.min(next(p.count), 100_000) }, () => next(p.type));
        if (name !== 'face' || !/^vertex_ind/.test(p.name)) continue;
        for (let k = 2; k < round.length; k++) for (const c of [round[0]!, round[k - 1]!, round[k]!]) { points.push(corners[c * 3]!, corners[c * 3 + 1]!, corners[c * 3 + 2]!); if (paint.length) painted.push(paint[c * 3]!, paint[c * 3 + 1]!, paint[c * 3 + 2]!); }
      }
      if (name === 'vertex') { corners.push(v.x!, v.y!, v.z!); if (isColor) paint.push(v.red ?? v.diffuse_red!, v.green ?? v.diffuse_green!, v.blue ?? v.diffuse_blue!); }
    }
  }
  if (points.length) return made([{ kind: 'mesh', points: points.done(), ...(painted.length && { colors: Uint8Array.from(painted) }) }], '');
  return made([{ kind: 'points', points: Float32Array.from(corners), ...(paint.length && { colors: Uint8Array.from(paint) }) }], '', [], { also: [`${(corners.length / 3).toLocaleString('en')} points`] });
}

// ---- 3MF and AMF: several parts, with their places, names and colors

type Attributes = Record<string, string>;
/** Goes through XML from start to end. The names come without what's before the colon. */
function eachTag(xml: Buffer | string, open: (tag: string, a: Attributes) => void, close: (tag: string, text: string) => void = () => {}) {
  let text = '';
  const own = (tag: string) => tag.slice(tag.indexOf(':') + 1);
  let depth = 0; // The parser gets very slow when it's thousands of tags deep, which only happens in damaged files.
  const parser = new Parser({
    onopentag: (tag, a) => { if (++depth > 1000) throw new Error('It has too many tags inside each other'); text = ''; open(own(tag), a); },
    ontext: (t) => { if (text.length < 100_000) text += t; },
    onclosetag: (tag) => { depth--; close(own(tag), text); text = ''; },
  }, { xmlMode: true });
  parser.end(xml.toString('utf8'));
}

function unpack(file: Buffer, wanted: RegExp, see: (name: string) => void = () => {}): Record<string, Buffer> {
  let total = 0;
  const all = unzipSync(file, { filter: ({ name, originalSize }) => {
    see(name);
    if (!wanted.test(name)) return false;
    if ((total += originalSize) > UNPACKED) throw tooLarge();
    return true;
  } });
  return Object.fromEntries(Object.entries(all).map(([name, data]) => [name.replace(/^\//, ''), Buffer.from(data.buffer, data.byteOffset, data.byteLength)]));
}

const MM: Record<string, number> = { micron: 0.001, millimeter: 1, centimeter: 10, inch: 25.4, foot: 304.8, feet: 304.8, meter: 1000 };
const isColor = (c?: string) => (c && /^#[0-9a-f]{6}/i.test(c) ? c.slice(0, 7).toLowerCase() : undefined);
/** Descriptions are web pages, and Bambu Studio writes them as text twice. */
const textOf = (html: string) => html.replace(/&lt;/g, '<').replace(/&gt;/g, '>').replace(/&amp;/g, '&').replace(/<br\s*\/?>|<\/(p|li|h\d)>/g, '\n').replace(/<[^>]*>/g, '')
  .replace(/&(?:nbsp|quot|lt|gt|amp|#(\d{2,5}));/g, (all, n) => (n ? String.fromCharCode(n) : { '&nbsp;': ' ', '&quot;': '"', '&lt;': '<', '&gt;': '>', '&amp;': '&' }[all]!)).replace(/\n\s*\n/g, '\n').trim();

/** Three directions and a place, as twelve numbers. */
type Place = number[];
const HERE: Place = [1, 0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0];
const placeOf = (t?: string): Place => { const n = t?.trim().split(/\s+/).map(Number); return n?.length === 12 && n.every(Number.isFinite) ? n : HERE; };
/** First `a`, then `b`. */
const then = (a: Place, b: Place): Place => {
  const out: Place = [];
  for (let r = 0; r < 4; r++) for (let c = 0; c < 3; c++) out.push(a[r * 3]! * b[c]! + a[r * 3 + 1]! * b[3 + c]! + a[r * 3 + 2]! * b[6 + c]! + (r === 3 ? b[9 + c]! : 0));
  return out;
};

interface Thing { name?: string; color?: string; corners: number[]; faces: number[]; beams: number[]; paint: (string | undefined)[]; brush: Map<number, string>; inside: { id: string; path: string; place: Place }[] }

/**
 * Bambu Studio, OrcaSlicer and PrusaSlicer let people paint on a part. A triangle then has a code, read from its end: it's
 * all of one filament, or split into two to four smaller ones that each have a code. 0 is the filament of the part.
 */
function brushed(code: string, corners: Corner3[], put: (corners: Corner3[], filament: number) => void) {
  let at = code.length;
  const next = () => (at > 0 ? parseInt(code[--at]!, 16) : 0);
  const half = (a: Corner3, b: Corner3): Corner3 => [(a[0] + b[0]) / 2, (a[1] + b[1]) / 2, (a[2] + b[2]) / 2];
  const go = (t: Corner3[], depth: number) => {
    const n = next();
    const sides = n & 3; // That have a new corner in the middle.
    if (!sides || depth > 12) return put(t, sides ? 0 : n >> 2 === 3 ? next() + 3 : n >> 2);
    const [a, b, c] = [0, 1, 2].map((i) => t[(i + (n >> 2)) % 3]!) as [Corner3, Corner3, Corner3];
    const [ab, bc, ca] = [half(a, b), half(b, c), half(c, a)];
    for (const piece of sides === 1 ? [[bc, c, a], [a, b, bc]] : sides === 2 ? [[b, c, ca], [ab, b, ca], [a, ab, ca]] : [[ab, bc, ca], [bc, c, ca], [ab, b, bc], [a, ab, ca]]) go(piece, depth + 1);
  };
  go(corners, 0);
}
type Corner3 = [number, number, number];

function threeMf(file: Buffer): Model {
  const extra: string[] = []; // Instructions and pictures that somebody put in it.
  const all = unpack(file, /\.(model|rels|config|gcode)$|^\/?(metadata\/(thumbnail|plate_1)|thumbnails\/[^/]*)\.png$/i, (name) => { if (/^\/?Auxiliaries\/(?!\.)[^.]+\./.test(name)) extra.push(name.slice(name.lastIndexOf('/') + 1)); });
  const main = Object.keys(all).find((n) => n.toLowerCase() === '3d/3dmodel.model') ?? Object.keys(all).find((n) => n.endsWith('.model'));
  const slicer = slicerSettings(all);
  const picture = Object.entries(all).find(([n]) => n.endsWith('.png'))?.[1];
  if (!main) throw new Error('There is no model in it');

  const things = new Map<string, Thing>();
  const about: Record<string, string> = {};
  const build: { id: string; path: string; place: Place }[] = [];
  let unit = 1;
  for (const [path, xml] of Object.entries(all)) {
    if (!path.endsWith('.model')) continue;
    const palettes = new Map<string, (string | undefined)[]>();
    let palette: (string | undefined)[] = [];
    let thing: Thing | undefined;
    let start = 0;
    let [pid, meta] = ['', ''];
    let hidden = false;
    eachTag(xml, (tag, a) => {
      if (tag === 'vertex') { if (thing && a.z !== undefined) thing.corners.push(Number(a.x), Number(a.y), Number(a.z)); } else if (tag === 'triangle') {
        if (!thing || a.v1 === undefined) return;
        const [v1, v2, v3] = [Number(a.v1), Number(a.v2), Number(a.v3)];
        const brush = a.paint_color ?? a['slic3rpe:mmu_segmentation'];
        if (brush && slicer.filaments.length) thing.brush.set(thing.faces.length, brush);
        thing.faces.push(v1, v2, v3);
        thing.paint.push(a.p1 !== undefined || a.pid !== undefined ? palettes.get(a.pid ?? pid)?.[Number(a.p1 ?? start)] : undefined);
      } else if (tag === 'beam') thing?.beams.push(Number(a.v1), Number(a.v2));
      else if (tag === 'object') {
        thing = { name: a.name ?? a.partnumber, corners: [], faces: [], beams: [], paint: [], brush: new Map(), inside: [] };
        [pid, start] = [a.pid ?? '', Number(a.pindex ?? 0)];
        thing.color = palettes.get(pid)?.[start];
        hidden = a.type === 'other' || a.type === 'support';
        if (!hidden) things.set(`${path}#${a.id}`, thing);
      } else if (tag === 'component') thing?.inside.push({ id: a.objectid!, path: (a['p:path'] ?? path).replace(/^\//, ''), place: placeOf(a.transform) });
      else if (tag === 'item') { if (path === main) build.push({ id: a.objectid!, path: (a['p:path'] ?? path).replace(/^\//, ''), place: placeOf(a.transform) }); } else if (tag === 'basematerials' || tag === 'colorgroup') palettes.set(a.id!, palette = []);
      else if (tag === 'base') palette.push(isColor(a.displaycolor));
      else if (tag === 'color') palette.push(isColor(a.color));
      else if (tag === 'metadata') meta = a.name ?? '';
      else if (tag === 'model' && path === main) unit = MM[a.unit ?? 'millimeter'] ?? 1;
    }, (tag, text) => { if (tag === 'metadata' && meta && path === main) about[meta.replace(/^\w+:/, '')] ??= textOf(text); });
  }

  // The same thing can be there many times, in things that are there many times.
  const colors = new Map<string, { plate: number; color: string; points: Numbers }>();
  const beams = new Numbers(); // A lattice of bars, drawn as lines.
  const names = new Set<string>();
  let [full, parts] = [false, 0];
  const into = (color: string, plate: number) => {
    const key = `${plate} ${color}`;
    let to = colors.get(key);
    if (!to) { if (colors.size > 500) to = colors.values().next().value!; else colors.set(key, to = { plate, color, points: new Numbers() }); }
    return to.points;
  };
  const put = (id: string, path: string, place: Place, color: string | undefined, plate: number, depth: number) => {
    const thing = things.get(`${path}#${id}`);
    if (!thing || depth > 20 || full) return;
    const from = slicer.things.get(id);
    if (thing.name ?? from?.name) names.add((from?.name ?? thing.name)!);
    color = thing.color ?? from?.color ?? color;
    if (thing.faces.length) parts++;
    for (let i = 0; i < thing.faces.length; i += 3) {
      const c = thing.paint[i / 3] ?? color ?? '';
      const to = into(c, plate);
      if (to.length > CORNERS * 3) { full = true; return; }
      const brush = thing.brush.get(i);
      const corners: Corner3[] = [];
      for (let k = 0; k < 3; k++) {
        const v = thing.faces[i + k]! * 3;
        const [x, y, z] = [thing.corners[v]! * unit, thing.corners[v + 1]! * unit, thing.corners[v + 2]! * unit];
        if (z === undefined) throw new Error('A face has a corner that isn\'t there');
        const corner: Corner3 = [x * place[0]! + y * place[3]! + z * place[6]! + place[9]! * unit, x * place[1]! + y * place[4]! + z * place[7]! + place[10]! * unit, x * place[2]! + y * place[5]! + z * place[8]! + place[11]! * unit];
        if (brush) corners.push(corner); else to.push(...corner);
      }
      if (brush) brushed(brush, corners, (piece, filament) => { const on = into(slicer.filaments[filament - 1]?.color ?? c, plate); if (on.length <= CORNERS * 3) for (const p of piece) on.push(...p); });
    }
    for (const b of thing.beams) {
      const [x, y, z] = thing.corners.slice(b * 3, b * 3 + 3).map((n) => n * unit) as [number, number, number];
      if (beams.length < CORNERS) beams.push(x * place[0]! + y * place[3]! + z * place[6]! + place[9]! * unit, x * place[1]! + y * place[4]! + z * place[7]! + place[10]! * unit, x * place[2]! + y * place[5]! + z * place[8]! + place[11]! * unit);
    }
    for (const c of thing.inside) {
      const part = from?.parts.get(c.id);
      if (part?.hidden) continue; // Settings for the slicer that have a shape, such as "no supports here".
      if (part?.name) names.add(part.name);
      put(c.id, c.path, then(c.place, place), part?.color ?? color, plate, depth + 1);
    }
  };
  const seen = new Map<string, number>(); // The same thing can be on several plates.
  for (const { id, path, place } of build) {
    const nth = seen.get(id) ?? 0;
    seen.set(id, nth + 1);
    put(id, path, place, undefined, slicer.on.get(`${id} ${nth}`) ?? slicer.plates.length, 0);
  }
  // Only the plates that have something on them, and what's next to them.
  const used = slicer.plates.length ? [...new Set([...colors.values()].filter((c) => c.points.length).map((c) => c.plate))].sort((a, b) => a - b) : [];
  const plates = used.length > 1 ? used.map((i): Plate => slicer.plates[i] ?? { name: 'Not on a plate' }) : undefined;

  const title = about.Title || undefined;
  const text = [about.Designer, about.Description, about.Copyright, about.LicenseTerms ?? about.License, about.Application, ...slicer.names, ...slicer.plates.map((p) => p.name), ...extra].filter((t) => t && t !== '[]').join('\n');
  // A file that's ready to print has what the printer does instead of the shapes.
  if (!colors.size && !beams.length) {
    const print = Object.keys(all).filter((n) => n.endsWith('.gcode')).sort((a, b) => a.localeCompare(b, 'en', { numeric: true }));
    if (print.length) {
      const first = readGcode(all[print[0]!]!);
      return { ...first, ...(title && { title }), facts: [first.facts, ...slicer.facts, print.length > 1 && `1 of ${print.length} plates`].filter(Boolean).join(' · '), text: [title, text, first.text].filter(Boolean).join('\n') };
    }
    if (picture) return { parts: [], title, picture, text: [title, text].filter(Boolean).join('\n'), facts: slicer.facts.join(' · ') || undefined };
  }
  const papers = extra.filter((name) => !/\.(png|jpe?g|webp|gif|bmp)$/i.test(name));
  const shown = new Set([...colors.values()].filter((c) => c.points.length).map((c) => c.color));
  const legend = slicer.filaments.filter((f, i, list) => shown.has(f.color) && list.findIndex((o) => o.color === f.color && o.name === f.name) === i);
  return made([...[...colors.values()].map(({ plate, color, points }): Part => ({ kind: 'mesh', ...(color && { color }), points: points.done(), ...(plates && { plate: used.indexOf(plate) }) })), { kind: 'lines', points: beams.done() }], plates ? undefined : 'mm', names, {
    title, text, ...(plates && { plates }), ...(legend.length && { legend }), ...(papers.length && { note: `Also in it: ${papers.slice(0, 3).join(', ')}${papers.length > 3 ? ` and ${papers.length - 3} more` : ''}` }),
    also: [plates && `${plates.length} plates`, parts > 1 && `${parts.toLocaleString('en')} parts`, ...slicer.facts], ...(full && { note: 'It\'s too large to show all of it' }) });
}

/** What Bambu Studio, OrcaSlicer and PrusaSlicer save next to the shapes: which filament a part gets, and what a print takes. */
function slicerSettings(all: Record<string, Buffer>) {
  interface Setting { name?: string; color?: string; hidden: boolean; parts: Map<string, Setting> }
  const things = new Map<string, Setting>();
  const names = new Set<string>();
  const facts: string[] = [];
  const plates: Plate[] = [];
  /** Which plate something is on, by its number and which one of it. */
  const on = new Map<string, number>();
  let settings: any = {};
  try { settings = JSON.parse(all['Metadata/project_settings.config']?.toString('utf8') ?? '{}'); } catch { /* Then without. */ }
  const filaments = ([] as string[]).concat(settings.filament_colour ?? []);
  const older = Object.fromEntries([...(all['Metadata/Slic3r_PE.config']?.toString('utf8') ?? '').matchAll(/^; ([\w ]+) = (.*)$/gm)].map((m) => [m[1], m[2]] as [string, string]));
  if (!filaments.length && older.extruder_colour) filaments.push(...older.extruder_colour.split(';').map((c: string, i: number) => c || older.filament_colour?.split(';')[i] || ''));

  const types = ([] as string[]).concat(settings.filament_type ?? older.filament_type?.split(';') ?? []);
  // Such as "Bambu PLA Basic @BBL P2S". One that lets all light through is shown as light gray.
  const kinds = ([] as string[]).concat(settings.filament_settings_id ?? older.filament_settings_id?.split(';') ?? []).map((k: string) => k.replace(/^"|"$/g, '').replace(/ @.*/, ''));
  const colorOf = (n: number) => { const c = String(filaments[n] ?? ''); return /^#[0-9a-f]{6}00$/i.test(c) ? '#e4e4e4' : isColor(c); };
  const spools = filaments.map((_, i) => ({ name: kinds[i] || types[i] || `Filament ${i + 1}`, color: colorOf(i) ?? '' }));

  for (const xml of [all['Metadata/model_settings.config'], all['Metadata/Slic3r_PE_model.config']]) {
    if (!xml) continue;
    let [thing, part]: (Setting | undefined)[] = [];
    let copy: Record<string, string> | undefined;
    eachTag(xml, (tag, a) => {
      if (tag === 'object') { things.set(a.id!, thing = { hidden: false, parts: new Map() }); part = undefined; } else if (tag === 'part') thing?.parts.set(a.id!, part = { hidden: !!a.subtype && a.subtype !== 'normal_part', parts: new Map() });
      else if (tag === 'plate' || tag === 'volume') { thing = part = undefined; if (tag === 'plate') plates.push({ name: `Plate ${plates.length + 1}` }); } else if (tag === 'model_instance') copy = {};
      else if (tag === 'metadata' && copy && a.key) copy[a.key] = a.value ?? '';
      else if (tag === 'metadata' && !thing && a.key === 'plater_name' && a.value && plates.length) plates.at(-1)!.name = a.value;
      else if (tag === 'metadata' && thing) {
        const to = part ?? thing;
        if (a.key === 'name') to.name = a.value;
        if (a.key === 'extruder') to.color = colorOf(Number(a.value) - 1);
      }
    }, (tag) => {
      if (tag === 'part') part = undefined;
      if (tag === 'model_instance' && copy) { on.set(`${copy.object_id} ${Number(copy.instance_id ?? 0)}`, plates.length - 1); copy = undefined; }
    });
  }
  for (const v of [settings.printer_model ?? older.printer_model, ...new Set(types)]) if (v) { names.add(v); if (facts.length < 4) facts.push(v); }
  const slices = all['Metadata/slice_info.config'];
  if (slices) {
    const each: Record<string, number>[] = [];
    eachTag(slices, (tag, a) => { if (tag === 'plate') each.push({}); else if (tag === 'metadata' && a.key && each.length) each.at(-1)![a.key] = Number(a.value) || 0; });
    const sum = (key: string, of = each) => of.reduce((n, p) => n + (p[key] ?? 0), 0);
    const takes = (of: typeof each) => [sum('prediction', of) && lasting(sum('prediction', of)), sum('weight', of) && `${Number(sum('weight', of).toFixed(1))} g`].filter((f): f is string => !!f);
    facts.push(...takes(each));
    for (const p of each) { const plate = plates[(p.index ?? 0) - 1]; if (plate) plate.facts = takes([p]).join(' · ') || undefined; }
  }
  return { things, names, facts, plates, on, filaments: spools };
}
export const lasting = (seconds: number) => { const m = Math.round(seconds / 60); return m >= 60 ? `${Math.floor(m / 60)} h ${m % 60} min` : `${Math.max(1, m)} min`; };

function amf(file: Buffer): Model {
  const xml = file[0] === 0x50 && file[1] === 0x4b ? Object.values(unpack(file, /\.amf$/i))[0] : file;
  if (!xml?.toString('latin1', 0, 1000).includes('<amf')) throw new Error('It isn\'t an AMF file');
  interface Volume { material?: string; color?: string; faces: number[] }
  const things = new Map<string, { corners: number[]; volumes: Volume[]; color?: string }>();
  const materials = new Map<string, string>();
  const placed: { id: string; n: Record<string, number> }[] = [];
  const names = new Set<string>();
  let [thing, volume, material, meta, unit]: any[] = [undefined, undefined, undefined, '', 1];
  let rgb: Record<string, number> = {};
  const path: string[] = [];
  eachTag(xml, (tag, a) => {
    path.push(tag);
    if (tag === 'amf') unit = MM[a.unit?.toLowerCase() ?? 'millimeter'] ?? 1;
    else if (tag === 'object') things.set(a.id!, thing = { corners: [], volumes: [] });
    else if (tag === 'volume') thing?.volumes.push(volume = { material: a.materialid, faces: [] });
    else if (tag === 'material') material = a.id;
    else if (tag === 'metadata') meta = a.type;
    else if (tag === 'instance') placed.push({ id: a.objectid!, n: {} });
    else if (tag === 'color') rgb = {};
  }, (tag, text) => {
    path.pop();
    const parent = path.at(-1);
    if (parent === 'coordinates') { if (tag === 'x' || tag === 'y' || tag === 'z') thing.corners.push(Number(text) * unit); } else if (parent === 'triangle') { if (/^v[123]$/.test(tag)) volume.faces.push(Number(text)); } else if (parent === 'instance') placed.at(-1)!.n[tag] = Number(text) || 0;
    else if (parent === 'color') rgb[tag] = Number(text) || 0;
    else if (tag === 'color') { const c = `#${['r', 'g', 'b'].map((k) => Math.round(Math.min(1, rgb[k] ?? 0) * 255).toString(16).padStart(2, '0')).join('')}`; if (parent === 'material') materials.set(material, c); else if (parent === 'volume') volume.color = c; else if (parent === 'object') thing.color = c; } else if (tag === 'metadata' && /^(name|description|author|company|cad)$/i.test(meta) && text.trim()) names.add(textOf(text));
    else if (tag === 'object') thing = undefined;
  });
  const parts: Part[] = [];
  let corners = 0;
  for (const { id, n } of placed.length ? placed.slice(0, 10_000) : [...things.keys()].map((id) => ({ id, n: {} as Record<string, number> }))) {
    const found = things.get(id);
    if (!found) continue;
    const [cos, sin] = [Math.cos((n.rz ?? 0) * Math.PI / 180), Math.sin((n.rz ?? 0) * Math.PI / 180)];
    for (const v of found.volumes) {
      if ((corners += v.faces.length) > CORNERS) break;
      const points = new Numbers();
      for (const f of v.faces) { const [x, y, z] = found.corners.slice(f * 3, f * 3 + 3) as [number, number, number]; points.push(x * cos - y * sin + (n.deltax ?? 0) * unit, x * sin + y * cos + (n.deltay ?? 0) * unit, z + (n.deltaz ?? 0) * unit); }
      parts.push({ kind: 'mesh', color: v.color ?? found.color ?? materials.get(v.material ?? ''), points: points.done() });
    }
  }
  return made(parts, 'mm', names, { also: [parts.length > 1 && `${parts.length.toLocaleString('en')} parts`] });
}

// ---- STEP, IGES and what FreeCAD saves: exact shapes, which OpenCascade makes triangles of

interface Shape { name?: string; color?: number[]; brep_faces: { first: number; last: number; color?: number[] | null }[]; attributes: { position: { array: number[] } }; index: { array: number[] } }
interface Node { name?: string; children?: Node[] }
interface Occt { ReadStepFile: Read; ReadIgesFile: Read; ReadBrepFile: Read }
type Read = (file: Uint8Array, how: object) => { success: boolean; root?: Node; meshes: Shape[] };
let occt: Promise<Occt> | undefined;
const openCascade = () => (occt ??= createRequire(import.meta.url)('occt-import-js')({ print: () => {}, printErr: () => {} }) as Promise<Occt>);

const hexOf = (c?: number[] | null) => (c ? `#${c.slice(0, 3).map((v) => Math.round(Math.max(0, Math.min(1, v)) * 255).toString(16).padStart(2, '0')).join('')}` : undefined);

async function shapesIn(ending: string, file: Buffer): Promise<{ parts: Part[]; names: string[] }> {
  const o = await openCascade();
  const read = /^st/.test(ending) ? o.ReadStepFile : /^ig/.test(ending) ? o.ReadIgesFile : o.ReadBrepFile;
  const { success, root, meshes } = read(file, { linearUnit: 'millimeter', linearDeflectionType: 'bounding_box_ratio', linearDeflection: 0.001, angularDeflection: 0.35 });
  if (!success) throw new Error('OpenCascade can\'t read it');
  const parts = meshes.map(({ color, brep_faces: faces, attributes, index }): Part => {
    const points = Float32Array.from(attributes.position.array);
    const corners = Uint32Array.from(index.array);
    let colors: Uint8Array | undefined;
    if (faces.some((f) => f.color && hexOf(f.color) !== hexOf(color))) {
      const base = (color ?? GRAY).map((v) => v * 255);
      colors = new Uint8Array(points.length);
      for (let i = 0; i < colors.length; i++) colors[i] = base[i % 3]!;
      for (const { first, last, color: own } of faces) if (own) for (let i = first * 3; i < (last + 1) * 3; i++) for (let k = 0; k < 3; k++) colors[corners[i]! * 3 + k] = own[k]! * 255;
    }
    return { kind: 'mesh', smooth: true, points, index: corners, ...(colors ? { colors } : { color: hexOf(color) }) };
  });
  const names: string[] = [];
  const walk = (n?: Node) => { if (n?.name) names.push(n.name); n?.children?.forEach(walk); };
  walk(root);
  return { parts, names: [...names, ...meshes.map((m) => m.name ?? '')] };
}
const GRAY = [0.7, 0.73, 0.77];

async function cad(ending: string, file: Buffer): Promise<Model> {
  const { parts, names } = await shapesIn(ending, file);
  const step = /^st/.test(ending) ? file.toString('latin1') : '';
  const about = step ? stepText(step) : [];
  if (!parts.some((p) => p.points.length) && /\bDOCUMENT_FILE\s*\(/.test(step)) return { parts: [], text: about.join('\n'), note: 'It only says how its parts go together, and those are in files of their own' };
  return made(parts, /^br/.test(ending) ? '' : 'mm', [...about, ...names.map(unwritten)], { also: [parts.length > 1 && `${parts.length.toLocaleString('en')} parts`] });
}

/** Names and numbers of the parts, and who made the file. */
function stepText(step: string): string[] {
  const words = [...(/FILE_NAME\s*\(([\s\S]*?)\)\s*;/.exec(step)?.[1] ?? '').matchAll(/'((?:[^']|'')*)'/g)].map((m) => m[1]!).filter((w) => !/^\d{4}-\d\d-\d\d/.test(w));
  for (const m of step.matchAll(/\bPRODUCT\s*\(\s*'((?:[^']|'')*)'\s*,\s*'((?:[^']|'')*)'\s*,\s*(?:'((?:[^']|'')*)'|\$)/g)) words.push(m[1]!, m[2]!, m[3] ?? '');
  return words.map(unwritten).filter((w) => /[\p{L}\p{N}]/u.test(w));
}
/** STEP writes letters outside of English as codes. */
const unwritten = (s: string) => s.replace(/''/g, '\'').replace(/\\X2\\([0-9A-F]*)\\X0\\/gi, (_, h: string) => (h.match(/.{4}/g) ?? []).map((c) => String.fromCharCode(parseInt(c, 16))).join('')).replace(/\\X\\([0-9A-F]{2})/gi, (_, h) => String.fromCharCode(parseInt(h, 16))).replace(/\\S\\(.)/g, (_, c: string) => String.fromCharCode(c.charCodeAt(0) + 128)).trim();

async function freeCad(file: Buffer): Promise<Model> {
  const all = unpack(file, /(^(Gui)?Document\.xml|\.brp|Thumbnail\.png)$/);
  if (!all['Document.xml']) throw new Error('It isn\'t a FreeCAD file');
  const things = new Map<string, { type: string; label?: string; shape?: string; shown: boolean; color?: string; place?: Place; inside: string[] }>();
  const of = (name: string) => { let t = things.get(name); if (!t) things.set(name, t = { type: '', shown: true, inside: [] }); return t; };
  const about: string[] = [];
  let [name, property] = ['', ''];
  const read = (tag: string, a: Attributes) => {
    if (tag === 'Object' || tag === 'ViewProvider') { name = a.name!; if (a.type) of(name).type = a.type; } else if (tag === 'Property') property = a.name!;
    else if (tag === 'String' && !name && /^(Label|Comment|Company|CreatedBy|License)$/.test(property) && a.value) about.push(a.value);
    else if (tag === 'String' && name && property === 'Label') of(name).label = a.value;
    else if (tag === 'Part' && name && property === 'Shape') of(name).shape = a.file;
    else if (tag === 'Bool' && name && property === 'Visibility') of(name).shown = a.value === 'true';
    else if (tag === 'Link' && name && property === 'Group') of(name).inside.push(a.value!);
    else if (tag === 'PropertyPlacement' && name && property === 'Placement') of(name).place = placedBy(a);
    else if (tag === 'PropertyColor' && name && property === 'ShapeColor') of(name).color = `#${(Number(a.value) >>> 8).toString(16).padStart(6, '0')}`;
  };
  eachTag(all['Document.xml'], read);
  name = '';
  if (all['GuiDocument.xml']) eachTag(all['GuiDocument.xml'], read);
  const list = [...things.values()];
  const names = [...about, ...list.map((t) => t.label)];
  const picture = all['thumbnails/Thumbnail.png'];
  // Where the parts of an assembly go is worked out by FreeCAD, so those only have their picture.
  const isAssembly = list.some((t) => /^(App::Link|Assembly::)/.test(t.type));
  // A shape has its own place in it, but not that of the group it's in.
  const around = new Map(list.filter((t) => t.type === 'App::Part').flatMap((t) => t.inside.map((i) => [things.get(i), t] as const)));
  const groups = (t?: (typeof list)[number], depth = 0): (typeof list) => { const g = t && depth < 20 ? around.get(t) : undefined; return g ? [g, ...groups(g, depth + 1)] : []; };
  const body = list.some((t) => t.type === 'PartDesign::Body'); // It has the shape of what's in it.
  const parts: Part[] = [];
  if (!isAssembly) {
    for (const t of list) {
      const outside = groups(t);
      const shape = t.shape && t.shown && outside.every((g) => g.shown) && !(body && /^(PartDesign|Sketcher)::(?!Body)/.test(t.type)) ? all[t.shape] : undefined;
      if (shape?.length) {
        const place = outside.reduce((at, g) => then(at, g.place ?? HERE), HERE);
        for (const p of (await shapesIn('brep', shape).catch(() => ({ parts: [] }))).parts) parts.push({ ...p, points: moved(p.points, place), color: t.color ?? p.color });
      }
    }
  }
  if (!parts.some((p) => p.points.length) && picture) return { parts: [], picture, text: names.filter(Boolean).join('\n') };
  return made(parts, 'mm', names, { also: [parts.length > 1 && `${parts.length} parts`] });
}

/** FreeCAD writes a turn as four numbers. */
function placedBy(a: Attributes): Place {
  const [x, y, z, w] = ['Q0', 'Q1', 'Q2', 'Q3'].map((k) => Number(a[k]) || 0) as [number, number, number, number];
  if (!(x || y || z || w)) return HERE;
  return [1 - 2 * (y * y + z * z), 2 * (x * y + z * w), 2 * (x * z - y * w), 2 * (x * y - z * w), 1 - 2 * (x * x + z * z), 2 * (y * z + x * w), 2 * (x * z + y * w), 2 * (y * z - x * w), 1 - 2 * (x * x + y * y), Number(a.Px) || 0, Number(a.Py) || 0, Number(a.Pz) || 0];
}
function moved(points: Float32Array, p: Place): Float32Array {
  if (p === HERE) return points;
  const out = new Float32Array(points.length);
  for (let i = 0; i < points.length; i += 3) for (let k = 0; k < 3; k++) out[i + k] = points[i]! * p[k]! + points[i + 1]! * p[3 + k]! + points[i + 2]! * p[6 + k]! + p[9 + k]!;
  return out;
}
