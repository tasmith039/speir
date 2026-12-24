// Reads G-code, the moves that a slicer makes for a 3D printer, or a CAM program for a milling machine. Also Prusa's
// binary kind, .bgcode.
import { inflateSync } from 'node:zlib';
import { CORNERS, lasting, measured, type Model, type Part } from './model.ts';

/** What a printer is making, as every slicer has its own words for it. */
const TYPES: { name: string; color: string; is: RegExp }[] = [
  { name: 'Outer wall', color: '#e76624', is: /^(external perimeter|outer wall|wall-outer|overhang (perimeter|wall))/i },
  { name: 'Inner wall', color: '#d28e05', is: /^(perimeter|inner wall|wall-inner|gap)/i },
  { name: 'Top and bottom', color: '#338ced', is: /^(solid|top|bottom|skin|internal solid|ironing)/i },
  { name: 'Infill', color: '#00a888', is: /^(internal infill|sparse infill|infill|fill|bridge|internal bridge)/i },
  { name: 'Support', color: '#9887ef', is: /^support/i },
  { name: 'Other', color: '#898781', is: /./ },
];
const OTHER = TYPES.length - 1;

export function readGcode(file: Buffer): Model {
  if (file.toString('latin1', 0, 4) === 'GCDE') file = unpacked(file);
  if (file.subarray(0, 4000).includes(0)) throw new Error('It isn\'t G-code');

  let points = new Float32Array(300_000);
  let types = new Uint8Array(50_000);
  let count = 0; // Of lines. Each has two corners.
  let full = false;
  const said: number[] = []; // Where each layer starts, as comments say, and as the height does.
  const seen: number[] = [];
  let layerHeight = NaN;
  let printing = false; // Until something is printed, every move could be the cut of a milling machine.
  let typed = false;
  let started = false; // Before the first move to the side, it's only coming from wherever it was.

  const at = [0, 0, 0, 0]; // x, y, z and the filament.
  const zero = [0, 0, 0];
  let [near, relative, relativeE, chosenE] = [1, false, false, false];
  let motion = -1;
  let type = OTHER;
  const v = new Float64Array(26);
  const has = (k: number) => !Number.isNaN(v[k]);

  const add = (x0: number, y0: number, z0: number, x1: number, y1: number, z1: number) => {
    if (full || count * 2 >= CORNERS) { full = true; return; }
    if (count * 6 + 6 > points.length) { const p = new Float32Array(points.length * 2); p.set(points); points = p; const t = new Uint8Array(types.length * 2); t.set(types); types = t; }
    points.set([x0 + zero[0]!, y0 + zero[1]!, z0 + zero[2]!, x1 + zero[0]!, y1 + zero[1]!, z1 + zero[2]!], count * 6);
    types[count++] = type;
  };

  function go() {
    const [x0, y0, z0] = at as [number, number, number];
    const to = [23, 24, 25].map((k, i) => (has(k) ? (relative ? at[i]! : 0) + v[k]! * near : at[i]!)) as [number, number, number];
    const pushed = has(4) ? v[4]! * near - (relativeE ? 0 : at[3]!) : 0;
    if (has(4)) at[3] = relativeE ? at[3]! + pushed : v[4]! * near;
    [at[0], at[1], at[2]] = to;
    const prints = pushed > 0;
    const moves = to[0] !== x0 || to[1] !== y0;
    if (prints && moves && !printing) { printing = true; count = 0; said.splice(0, said.length, ...(said.length ? [0] : [])); }
    started ||= moves;
    if (printing ? !prints || !moves : motion === 0 || !started || (!moves && to[2] === z0)) return;
    if (printing && !(Math.abs(to[2] - layerHeight) < 1e-4)) { layerHeight = to[2]; seen.push(count); }
    if (motion < 2) return add(x0, y0, z0, ...to);
    // Part of a circle, by its middle or its size.
    let [cx, cy] = [x0 + (has(8) ? v[8]! * near : 0), y0 + (has(9) ? v[9]! * near : 0)];
    const clockwise = motion === 2;
    if (has(17) && !has(8) && !has(9)) {
      const [dx, dy] = [to[0] - x0, to[1] - y0];
      const d = Math.hypot(dx, dy);
      const r = v[17]! * near;
      const h = (Math.sqrt(Math.max(0, r * r - (d * d) / 4)) / (d || 1)) * ((r > 0) === clockwise ? 1 : -1);
      [cx, cy] = [(x0 + to[0]) / 2 + dy * h, (y0 + to[1]) / 2 - dx * h];
    }
    const r = Math.hypot(x0 - cx, y0 - cy);
    const from = Math.atan2(y0 - cy, x0 - cx);
    let turn = Math.atan2(to[1] - cy, to[0] - cx) - from;
    if (clockwise) { while (turn >= -1e-9) turn -= 2 * Math.PI; } else while (turn <= 1e-9) turn += 2 * Math.PI;
    if (!moves && !has(8) && !has(9)) return;
    const steps = Math.max(1, Math.min(90, Math.ceil(Math.abs(turn) / 0.12)));
    let [px, py, pz] = [x0, y0, z0];
    for (let i = 1; i <= steps; i++) {
      const a = from + (turn * i) / steps;
      const [x, y, z] = i === steps ? to : [cx + r * Math.cos(a), cy + r * Math.sin(a), z0 + ((to[2] - z0) * i) / steps];
      add(px, py, pz, x, y, z);
      [px, py, pz] = [x, y, z];
    }
  }

  function comment(from: number, to: number) {
    const c = file.toString('latin1', from, Math.min(to, from + 60)).trim();
    const kind = /^(?:TYPE|FEATURE):\s*(.+)/.exec(c)?.[1];
    if (kind) { type = TYPES.findIndex((t) => t.is.test(kind)); typed = true; } else if (/^(LAYER_CHANGE|CHANGE_LAYER|LAYER:\s*\d+|layer \d+)/.test(c)) said.push(count);
  }

  const n = file.length;
  for (let i = 0; i < n;) {
    v.fill(NaN);
    const codes: number[] = [];
    let ok = true;
    // One line: letters, each with a number.
    for (; i < n && file[i] !== 10 && file[i] !== 13; i++) {
      let c = file[i]!;
      if (c === 59) { // ;
        const from = i + 1;
        while (i < n && file[i] !== 10 && file[i] !== 13) i++;
        comment(from, i);
        break;
      }
      if (c === 40) { while (i < n && file[i] !== 41 && file[i] !== 10) i++; i -= file[i] === 10 ? 1 : 0; continue; } // ( … )
      if (c === 42) { while (i < n && file[i] !== 10 && file[i] !== 13) i++; break; } // * and a checksum
      if (c <= 32 || !ok) continue;
      if (c >= 97) c -= 32;
      if (c < 65 || c > 90) { ok = false; continue; }
      let j = i + 1;
      while (file[j] === 32) j++;
      let sign = 1;
      if (file[j] === 45) { sign = -1; j++; } else if (file[j] === 43) j++;
      let [value, digits, part] = [0, 0, 0];
      for (; j < n; j++) {
        const d = file[j]!;
        if (d >= 48 && d <= 57) { value = value * 10 + d - 48; digits++; if (part) part *= 10; } else if (d === 46 && !part) part = 1;
        else break;
      }
      if (!digits) { ok = false; continue; }
      value = (sign * value) / (part || 1);
      if (c === 71) codes.push(value); else if (c === 77) { if (value === 82 || value === 83) { relativeE = value === 83; chosenE = true; } } else v[c - 65] = value;
      i = j - 1;
    }
    i++;
    if (!ok && !codes.length) continue;
    let does = codes.length === 0 && motion >= 0 && (has(23) || has(24) || has(25));
    for (const g of codes) {
      if (g >= 0 && g <= 3 && Number.isInteger(g)) { motion = g; does = true; } else if (g === 20) near = 25.4;
      else if (g === 21) near = 1;
      else if (g === 90 || g === 91) { relative = g === 91; if (!chosenE) relativeE = relative; } else if (g === 28) { const some = has(23) || has(24) || has(25); for (const k of [0, 1, 2]) if (!some || has(23 + k)) at[k] = zero[k] = 0; does = false; } else if (g === 92) {
        const some = has(23) || has(24) || has(25) || has(4);
        for (const k of [0, 1, 2]) if (!some || has(23 + k)) { const now = some ? v[23 + k]! * near : 0; zero[k]! += at[k]! - now; at[k] = now; }
        if (!some || has(4)) at[3] = some ? v[4]! * near : 0;
        does = false;
      } else if (g === 53 || g === 10 || g === 4) does = false;
    }
    if (does && motion >= 0) go();
  }
  if (!count) throw new Error('There are no moves in it');

  points = points.slice(0, count * 6);
  const colors = new Uint8Array(count * 6);
  const paint = TYPES.map(({ color }) => [1, 3, 5].map((k) => parseInt(color.slice(k, k + 2), 16)));
  const plain = typed ? undefined : paint[2]!;
  const used = new Set<number>();
  for (let k = 0; k < count; k++) {
    const c = plain ?? paint[types[k]!]!;
    used.add(types[k]!);
    // Lines have no shadow, so walls that go another way are a little darker.
    const [dx, dy] = [points[k * 6 + 3]! - points[k * 6]!, points[k * 6 + 4]! - points[k * 6 + 1]!];
    const light = 0.6 + (0.4 * Math.abs(dx * 0.8 + dy * 0.6)) / (Math.hypot(dx, dy) || 1);
    for (let q = 0; q < 6; q++) colors[k * 6 + q] = c[q % 3]! * light;
  }

  const starts = [...new Set(said.length > 1 ? [0, ...said.slice(1)] : seen)].filter((s) => s < count); // What comes before the first layer is part of it.
  const layers = printing && starts.length > 1 && starts.length <= 20_000 ? [...starts.slice(1), count].map((c) => c * 2) : undefined;
  const part: Part = { kind: 'lines', points, colors, ...(layers && { layers }) };

  // The line that a printer starts with to clean the nozzle isn't part of what it makes.
  let own = points;
  if (typed && used.size > 1) { const k = new Float32Array(points.length); let l = 0; for (let q = 0; q < count; q++) if (types[q] !== OTHER) { k.set(points.subarray(q * 6, q * 6 + 6), l); l += 6; } own = k.subarray(0, l); }
  const bed = Float32Array.of(own[0]!, own[1]!, 0); // A line is as high as its top, and the first one lies on this.
  const { facts, text } = about(file);
  return {
    parts: [part], text,
    facts: [measured([{ kind: 'lines', points: own }, ...(printing ? [{ kind: 'points' as const, points: bed }] : [])], 'mm'), layers && `${layers.length.toLocaleString('en')} layers`, ...facts].filter(Boolean).join(' · '),
    legend: !typed ? undefined : TYPES.filter((_, k) => used.has(k)).map(({ name, color }) => ({ name, color })),
    ...((full as boolean) && { note: 'It\'s too large to show all of it' }),
  };
}

/** What the slicer wrote in the comments, before or after the moves. */
function about(file: Buffer): { facts: string[]; text: string } {
  const edge = 200_000;
  const ends = file.length > edge * 2 ? `${file.toString('utf8', 0, edge)}\n${file.toString('utf8', file.length - edge)}` : file.toString('utf8');
  const lines = [...ends.matchAll(/^\s*[;(][;\s]*(.*?)\)?\s*$/gm)].map((m) => m[1]!);
  const all = lines.join('\n');
  const get = (...names: string[]) => { for (const n of names) { const f = new RegExp(`(?:^|; *)${n.replace(/[[\]()]/g, '\\$&')} *[=:] *([^\\n]+)`, 'im').exec(all)?.[1]?.trim(); if (f) return f; } return undefined; };
  const time = get('total estimated time', 'estimated printing time (normal mode)', 'model printing time', 'print time', 'estimated_time');
  const seconds = Number(/^TIME: *(\d+)/m.exec(all)?.[1] ?? 0) || [...(time?.split(';')[0] ?? '').matchAll(/([\d.]+) *([dhms])/g)].reduce((s, [, n, u]) => s + Number(n) * { d: 86400, h: 3600, m: 60, s: 1 }[u as 'd']!, 0);
  const grams = get('total filament used [g]', 'filament used [g]', 'total filament weight [g]', 'filament weight [g]')?.split(/[;,]/).reduce((s, g) => s + (Number(g) || 0), 0);
  const material = [...new Set(get('filament_type')?.split(';') ?? [])].join(', ');
  const printer = get('printer_model', 'TARGET_MACHINE.NAME');
  // The first lines often say what it is. Settings and pictures would only be in the way.
  const first = lines.slice(0, 400).filter((l) => /\p{L}{3}/u.test(l) && l.includes(' ') && !/^[\w \[\].()%-]+ *[=:]( |$)/.test(l) && !/^[\w+/=]{40,}$/.test(l) && !/^(thumbnail|TYPE|FEATURE|LAYER|WIPE|HEIGHT|WIDTH|printing object|stop printing)/i.test(l)).slice(0, 30);
  return { facts: [seconds > 0 && lasting(seconds), grams && `${Number(grams.toFixed(1))} g`, material, printer].filter((f): f is string => !!f), text: [...new Set([printer, material, get('filament_settings_id'), get('print_settings_id'), ...first])].filter(Boolean).join('\n') };
}

// ---- Prusa's binary G-code: https://github.com/prusa3d/libbgcode/blob/main/doc/specifications.md

function unpacked(file: Buffer): Buffer {
  const out: Buffer[] = [];
  const checked = file.readUInt16LE(8) === 1;
  let size = 0;
  for (let at = 10; at + 8 <= file.length;) {
    const [type, packing, full] = [file.readUInt16LE(at), file.readUInt16LE(at + 2), file.readUInt32LE(at + 4)];
    const long = packing ? file.readUInt32LE(at + 8) : full;
    at += packing ? 12 : 8;
    const encoding = file.readUInt16LE(at);
    at += type === 5 ? 6 : 2;
    const data = file.subarray(at, at + long);
    at += long + (checked ? 4 : 0);
    if (type === 5) continue; // Pictures.
    if ((size += full) > 400_000_000) throw Object.assign(new Error('Too large'), { officeIssue: { code: 'LIMIT' } });
    const plain = packing === 1 ? inflateSync(data, { maxOutputLength: full }) : packing ? heatshrink(data, packing === 2 ? 11 : 12, full) : data;
    out.push(type === 1 ? (encoding ? meatpack(plain) : plain) : Buffer.from(plain.toString('utf8').replace(/^([^=\n]+)=/gm, '; $1 = ')), Buffer.from('\n'));
  }
  return Buffer.concat(out);
}

/** Either one byte, or how far back to copy how many from. */
function heatshrink(data: Buffer, window: number, size: number): Buffer {
  const out = Buffer.alloc(size);
  let [bit, at] = [0, 0];
  const take = (n: number) => { let r = 0; for (; n; n--, bit++) r = (r << 1) | ((data[bit >> 3]! >> (7 - (bit & 7))) & 1); return r; };
  while (at < size && bit + 9 <= data.length * 8) {
    if (take(1)) { out[at++] = take(8); continue; }
    if (bit + window + 4 > data.length * 8) break;
    const back = take(window) + 1;
    for (let n = take(4) + 1; n && at < size; n--, at++) out[at] = out[at - back] ?? 0;
  }
  return out.subarray(0, at);
}

/** Two of the most common letters in one byte. */
function meatpack(data: Buffer): Buffer {
  const out = Buffer.alloc(data.length * 2);
  let at = 0;
  let [active, spaces, orders, order, whole, waiting] = [false, true, 0, false, 0, 0];
  const letter = (n: number) => (n === 11 && !spaces ? 69 : '0123456789. \nGX'.charCodeAt(n));
  const one = (c: number) => {
    if (!active) { out[at++] = c; return; }
    if (whole) { out[at++] = c; whole--; if (waiting) { out[at++] = waiting; waiting = 0; } return; }
    const [low, high] = [c & 15, c >> 4];
    if (low === 15) { whole = high === 15 ? 2 : 1; if (high !== 15) waiting = letter(high); return; }
    out[at++] = letter(low);
    if (letter(low) !== 10) { if (high === 15) whole++; else out[at++] = letter(high); }
  };
  for (const c of data) {
    if (c === 255) { if (orders) { order = true; orders = 0; } else orders++; continue; }
    if (order) { order = false; if (c === 251) active = true; else if (c === 250) active = false; else if (c === 249) { active = false; spaces = true; } else if (c === 247) spaces = false; else if (c === 246) spaces = true; continue; }
    if (orders) { one(255); orders = 0; }
    one(c);
  }
  return out.subarray(0, at);
}
