import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';
import CFB from 'cfb';
import sharp from 'sharp';
import { rc4, unlockSlides } from './old-ppt.ts';
import { look, nameFor, type Preview, read } from './read.ts';
import { Unlocked } from './unlocked.ts';
import { ball3mf, DANGEROUS, dxfLine, dxfText, GCODE, HEIC, HOSTILE, lockOldSlides, make3mf, makeBambu, makeDxf, makeExcel, makeMessage, makePdf, makeSlides, makeStep, makeStl, makeWord, mesh3mf, paragraph, PICTURE, wordPicture } from './sample.ts';

const open = async (name: string, data: Buffer | string) => read(await nameFor(name, Buffer.from(data)), Buffer.from(data));
const plain = ({ html: _, ...rest }: Preview) => rest;
const crlf = (text: string) => text.trim().replace(/\n/g, '\r\n');

const CALENDAR = crlf(`
BEGIN:VCALENDAR
VERSION:2.0
BEGIN:VTIMEZONE
TZID:Here
BEGIN:STANDARD
DTSTART:19700101T000000
TZOFFSETFROM:+0200
TZOFFSETTO:+0200
END:STANDARD
END:VTIMEZONE
BEGIN:VEVENT
UID:1
SUMMARY:Roof inspection
DTSTART;TZID=Here:20260504T100000
DTEND;TZID=Here:20260504T113000
RRULE:FREQ=WEEKLY;INTERVAL=2;COUNT=5
LOCATION:Main street 5\\, Utrecht
ORGANIZER;CN=Ann Lee:mailto:Ann@example.com
ATTENDEE;CN="Bo <b>":mailto:bo@example.com
END:VEVENT
END:VCALENDAR`);
const CONTACTS = crlf(`
BEGIN:VCARD
VERSION:3.0
FN:Ann Lee
ORG:Roofs Ltd;Sales
TEL;TYPE=CELL:+31 6 1234
EMAIL:Ann@example.com
END:VCARD
BEGIN:VCARD
VERSION:2.1
N:Old;Phone
TEL;CELL:0612
NOTE;ENCODING=QUOTED-PRINTABLE;CHARSET=UTF-8:Caf=C3=A9=
 bar
END:VCARD`);
const mail = (html: string) => crlf(`
From: "Ann Lee" <Ann@Example.com>
To: Bo <bo@example.com>
Subject: =?UTF-8?Q?Caf=C3=A9_plans?=
Date: Mon, 4 May 2026 10:00:00 +0200
MIME-Version: 1.0
Content-Type: multipart/mixed; boundary=b

--b
Content-Type: text/html; charset=utf-8

${html}
--b
Content-Type: image/png
Content-ID: <p1>
Content-Transfer-Encoding: base64

${PICTURE.toString('base64')}
--b
Content-Type: application/pdf
Content-Disposition: attachment; filename=menu.pdf
Content-Transfer-Encoding: base64

aGVsbG8=
--b--`);

test('email: who, when, the words, its pictures and what is attached', async () => {
  const m = await open('plans.eml', mail('<p>See <b>you</b> there <img src="cid:p1"></p>'));
  assert.deepEqual(plain(m), {
    kind: 'mail', show: 'page', title: 'Café plans', from: { name: 'Ann Lee', email: 'Ann@Example.com' }, to: [{ name: 'Bo', email: 'bo@example.com' }], cc: [],
    people: ['ann@example.com', 'bo@example.com'], date: '2026-05-04T08:00:00.000Z', text: 'See you there', attachments: [{ name: 'menu.pdf', size: 5 }],
  });
  assert.equal(m.html, `<p>See <b>you</b> there <img src="data:image/png;base64,${PICTURE.toString('base64')}" /></p>`);
  assert.equal((await open('plans.msg', makeMessage({ subject: 'Hi', from: ['Ann', 'ann@example.com'], text: 'x' }))).title, 'Hi');
});

test('Word: headings, both ways to make a list, tables, and pictures made smaller', async () => {
  const large = await sharp({ create: { width: 3000, height: 1500, channels: 3, background: '#888', noise: { type: 'gaussian', mean: 128, sigma: 60 } } }).png().toBuffer();
  const d = await open('plan.docx', makeWord(paragraph('Plan', 'Heading1') + paragraph('5 < 6 & <b>more</b>') + paragraph('one', 'ListBullet') + paragraph('two', 'ListBullet') + `<w:tbl><w:tr><w:tc>${paragraph('cell')}</w:tc></w:tr></w:tbl>` + wordPicture, large));
  assert.deepEqual([d.kind, d.show, d.exact, d.text], ['document', 'page', true, 'Plan\n5 < 6 & <b>more</b>\none\ntwo\ncell']);
  assert.match(d.html!, /<h1[^>]*>Plan<\/h1>/);
  assert.match(d.html!, /5 &lt; 6 &amp; &lt;b&gt;more/);
  assert.match(d.html!, /<ul>\s*<li[^>]*>one<\/li>\s*<li[^>]*>two<\/li>\s*<\/ul>/);
  assert.match(d.html!, /<td><p>cell<\/p>/);
  const picture = Buffer.from(/src="data:image\/jpeg;base64,([^"]+)"/.exec(d.html!)![1]!, 'base64');
  assert.equal((await sharp(picture).metadata()).width, 1600);
  assert.ok(picture.length < large.length / 4);
});

test('PowerPoint: every slide, with its notes', async () => {
  const s = await open('talk.pptx', makeSlides([{ lines: ['Winter', 'Heat pumps'], notes: 'Say hello' }, { lines: ['Costs'] }]));
  assert.deepEqual([s.kind, s.exact, s.text], ['slides', true, 'Winter\nHeat pumps\nSay hello\nCosts']);
  assert.equal(s.html!.match(/<section class="slide">/g)!.length, 2);
  assert.match(s.html!, /class="slide-note"><p>Say hello/);
});

test('Excel: what the cells show, a tab for each sheet, and nothing that was hidden', async () => {
  const rows = Array.from({ length: 1500 }, (_, i) => [`row${i}`, i / 10]);
  const s = await open('orders.xlsx', makeExcel([{ name: 'Orders <1>', rows: [['Day', 'Price'], [{ value: 46146, style: 1 }, 8.200000000000001], ...rows] }, { name: 'Second', rows: [['b2']], merged: 'A1:C2' }, { name: 'Secret', hidden: true, rows: [['salary']] }]));
  assert.deepEqual([s.kind, s.exact, s.note], ['sheet', true, 'Only the beginning is shown. All of it is searched']);
  assert.match(s.html!, /<nav class="tabs"><a href="#sheet1">Orders &lt;1&gt;<\/a><a href="#sheet2">Second<\/a><\/nav>/);
  assert.match(s.html!, /<tr><th>2<\/th><td[^>]*>[^<]*2026[^<]*<\/td><td class="n">8.2<\/td><\/tr>/);
  assert.match(s.html!, /<section class="sheet" id="sheet2">.*<tr><th>1<\/th><td rowspan="2" colspan="3">b2<\/td><\/tr><tr><th>2<\/th><\/tr>/);
  assert.match(s.html!, /row900</);
  assert.doesNotMatch(s.html!, /row1200</);
  assert.match(s.text, /row1499/);
  assert.doesNotMatch(s.text + s.html, /salary|Secret/);
});

test('Excel files from programs that call the first sheet sheet.xml have all their sheets', async () => {
  const s = await open('export.xlsx', makeExcel([{ name: 'Orders', part: 'sheet.xml', rows: [['first']] }, { name: 'More', part: 'sheet2.xml', rows: [['second']] }]));
  assert.equal(s.text, 'Orders\nfirst\n\nMore\nsecond');
});

test('Word: what is at the top of every page is there once', async () => {
  const d = await open('letter.docx', makeWord(paragraph('Dear Bo'), PICTURE, 'Case <47>'));
  assert.equal(d.text, 'Case <47>\nDear Bo');
  assert.match(d.html!, /^<header>Case &lt;47&gt;<\/header><div class="container"><p>Dear Bo<\/p>/);
});

test('tables, with any separator', async () => {
  const t = await open('money.csv', 'Name;Amount\n"Bo; <Jr>";1,50\n');
  assert.deepEqual([t.kind, t.text], ['sheet', 'Name\tAmount\nBo; <Jr>\t1,50']);
  assert.match(t.html!, /<td class="b">Name<\/td>.*<td>Bo; &lt;Jr&gt;<\/td><td class="n">1,50<\/td>/);
});

test('PDF: its words to search, and the browser shows it', async () => {
  assert.deepEqual(await open('manual.pdf', makePdf('Bleed the pump')), { kind: 'pdf', show: 'file', text: 'Bleed the pump' });
});

test('appointments and contacts', async () => {
  const e = await open('invite.ics', CALENDAR);
  assert.deepEqual([e.kind, e.title, e.date, e.people], ['event', 'Roof inspection', '2026-05-04T08:00:00.000Z', ['ann@example.com', 'bo@example.com']]);
  assert.match(e.text, /Monday, 4 May 2026 at 10:00 to 11:30\nTime zone: Here\nRepeats every 2 weeks, 5 times\nWhere\nMain street 5, Utrecht/);
  assert.match(e.html!, /Bo &lt;b&gt;, bo@example.com/);
  const c = await open('people.vcf', CONTACTS);
  assert.deepEqual([c.kind, c.title, c.people], ['contact', '2 contacts', ['ann@example.com']]);
  assert.match(c.text, /Ann Lee\nOrganisation\nRoofs Ltd, Sales\nPhone\n\+31 6 1234 \(cell\)[^]*Old, Phone\nPhone\n0612 \(cell\)\nNotes\nCafé bar/);
});

test('pictures from phones and scanners become JPG', async () => {
  const page = (n: number) => sharp({ create: { width: 40, height: 20, channels: 3, background: { r: n, g: 0, b: 0 } } }).png().toBuffer();
  const scan = await sharp([await page(1), await page(200)], { join: { animated: true } }).tiff().toBuffer();
  for (const [name, data, pictures] of [['photo.heic', HEIC, 1], ['scan.tiff', scan, 2]] as const) {
    const p = await open(name, data);
    assert.deepEqual([p.kind, p.show, p.html!.match(/<img src="data:image\/jpeg;base64,/g)!.length], ['picture', 'page', pictures], name);
  }
  const [r, g, b] = await sharp(Buffer.from(/base64,([^"]+)/.exec((await open('photo.heic', HEIC)).html!)![1]!, 'base64')).raw().toBuffer();
  assert.ok(r! > 180 && g! < 80 && b! < 80, `it isn't red but ${r}, ${g}, ${b}`);
  assert.deepEqual(await open('photo.png', PICTURE), { kind: 'picture', show: 'file', text: '' });
});

test('text in any encoding, JSON on one line, and Markdown', async () => {
  for (const [data, text] of [[Buffer.from('caf\xe9', 'latin1'), 'café'], [Buffer.from('\ufeffcafé', 'utf16le'), 'café'], ['  if x:\r\n    y()', '  if x:\n    y()']] as const) assert.deepEqual(await open('some.code', data), { kind: 'text', show: 'page', text });
  assert.equal((await open('a.json', '{"id":12345678901234567890,"a":[1.50,{"b":"{,}"}],"c":[]}')).text, '{\n  "id": 12345678901234567890,\n  "a": [\n    1.50,\n    {\n      "b": "{,}"\n    }\n  ],\n  "c": []\n}');
  const m = await open('todo.md', '# Do\n\n- [x] **this**\n- [ ] that');
  assert.match(m.html!, /<h1>Do<\/h1>\s*<ul>\s*<li>☑ <strong>this<\/strong><\/li>\s*<li>☐ that<\/li>/);
  assert.deepEqual(await open('some.thing', Buffer.from([1, 2, 0, 3])), { kind: 'other', show: 'none', text: '' });
});

/** What viewer.js gets. */
const shapes = async (name: string, data: Buffer) => {
  const packed = await look(name, data);
  const length = packed.readUInt32LE(0);
  const { parts, ...rest } = JSON.parse(packed.toString('utf8', 4, 4 + length));
  const numbers = (p?: [number, number]) => p && Array.from({ length: p[1] }, (_, i) => Number(packed.readFloatLE(4 + length + p[0] + i * 4).toFixed(3)));
  return { ...rest, parts: parts.map((p: any) => ({ ...p, points: numbers(p.points) })) };
};

test('drawings: each sheet, what is written on it, and how large it is', async () => {
  const file = makeDxf({
    header: '9|$TITLE|1|Roof plan|', blocks: { WINDOW: dxfLine(0, 0, 10, 0) + dxfText('W1') },
    model: `${dxfLine(0, 0, 100, 50)}0|INSERT|2|WINDOW|8|walls|10|20|20|10|50|90|${dxfText('Ridge %%c12')}0|CIRCLE|8|walls|10|50|20|25|40|5|0|MTEXT|8|notes|10|5|20|9|40|2|1|{\\fArial;Two}\\Plines|`,
    sheets: { 'A-01': `${dxfLine(0, 0, 5, 5)}${dxfText('Section <A>')}`, Empty: '' },
  });
  assert.deepEqual(await open('plan.dxf', file), { kind: 'drawing', show: 'drawing', sheets: ['Model', 'A-01'], title: 'Roof plan', facts: '100 × 50 mm', text: 'Roof plan\nW1\nRidge Ø12\nTwo\nlines\nSection <A>' });
  const [model, sheet] = await Promise.all([0, 1].map(async (n) => (await look('plan.dxf', file, n)).toString()));
  assert.match(model!, /^<svg [^>]*viewBox="0 0 104000 54000"/);
  assert.match(model!, /M2000 52000l100000-50000M22000 42000l0-10000/); // The block is turned.
  assert.match(sheet!, />Section &lt;A&gt;</);
  await assert.rejects(look('plan.dxf', file, 2), /no such sheet/);
});

test('drawings with only 3D shapes say so', async () => {
  const { show, note } = await open('part.dxf', makeDxf({ model: '0|3DSOLID|8|0|1|x|' }));
  assert.deepEqual([show, note], ['none', 'It only has 3D shapes, in a form that only a CAD program can show']);
});

test('3D files: how large they are, and their parts, names and colors', async () => {
  assert.deepEqual(await open('foot.stl', makeStl([10, 20, 30])), { kind: 'model', show: 'model', text: '', facts: '10 × 20 × 30 (usually mm)' });
  assert.equal((await open('foot.stl', makeStl([10, 20, 30], 'Lamp foot'))).text, 'Lamp foot');
  assert.deepEqual(await open('bracket.step', makeStep([10, 20, 30], 'Bracket')), { kind: 'model', show: 'model', text: 'Bracket', facts: '10 × 20 × 30 mm' });
  const square = 'o Tile\nv 0 0 0\nv 4 0 0\nv 4 4 0\nv 0 4 0\nf 1 2 3 4\n';
  assert.deepEqual(plain(await open('tile.obj', square)), { kind: 'model', show: 'model', text: 'Tile', facts: '4 × 4 × 0' });
  assert.deepEqual((await shapes('tile.obj', Buffer.from(square))).parts[0].points, [0, 0, 0, 4, 0, 0, 4, 4, 0, 0, 0, 0, 4, 4, 0, 0, 4, 0]);
  assert.equal((await open('tile.off', 'OFF\n4 1 0\n0 0 0\n4 0 0\n4 4 0\n0 4 0\n4 0 1 2 3\n')).facts, '4 × 4 × 0');
  assert.equal((await open('scan.ply', 'ply\nformat ascii 1.0\nelement vertex 2\nproperty float x\nproperty float y\nproperty float z\nend_header\n0 0 0\n1 2 3\n')).facts, '1 × 2 × 3 · 2 points');
});

test('3MF: parts that are there twice, in inches, with what the slicer knows', async () => {
  const shade = `<object id="1" name="Shade">${mesh3mf([1, 2, 3])}</object><object id="2"><components><component objectid="1"/><component objectid="1" transform="1 0 0 0 1 0 0 0 1 4 0 0"/></components></object>`;
  const settings = '<config><object id="2"><metadata key="name" value="Two shades"/><metadata key="extruder" value="2"/></object></config>';
  const file = make3mf(shade, '<item objectid="2"/>', { 'Metadata/model_settings.config': settings, 'Metadata/project_settings.config': JSON.stringify({ filament_colour: ['#FFFFFF', '#FF8800'], printer_model: 'P1S' }), 'Metadata/slice_info.config': '<config><plate><metadata key="prediction" value="3900"/><metadata key="weight" value="12.5"/></plate></config>' }, 'inch');
  const { text, ...rest } = await open('lamp.3mf', file);
  assert.deepEqual(rest, { kind: 'model', show: 'model', title: 'Lamp', facts: '127 × 50.8 × 76.2 mm · 2 parts · P1S · 1 h 5 min · 12.5 g' });
  for (const word of ['Lamp', 'Shade', 'Two shades', 'P1S']) assert.ok(text.includes(word), word);
  const { parts, size } = await shapes('lamp.3mf', file);
  assert.deepEqual([parts.length, parts[0].color, parts[0].points.length, size.from], [1, '#ff8800', 2 * 12 * 9, [0, 0, 0]]);
});

test('Bambu Studio: plates, painted parts, and the filaments of each', async () => {
  const filaments = [{ name: 'Bambu PLA Basic', type: 'PLA', color: '#FFFFFFFF' }, { name: 'Bambu PLA Matte', type: 'PLA', color: '#FF0000FF' }, { name: 'Bambu PETG Translucent', type: 'PETG', color: '#00000000' }, { name: 'Bambu TPU', type: 'TPU', color: '#123456FF' }];
  // One triangle of 8 mm². The first is all red. The second is split in four, and only the middle is red. The third is split in three.
  const painted = (code: string) => `<mesh><vertices><vertex x="0" y="0" z="0"/><vertex x="4" y="0" z="0"/><vertex x="0" y="4" z="0"/></vertices><triangles><triangle v1="0" v2="1" v3="2" paint_color="${code}"/></triangles></mesh>`;
  const at = (x: number) => ({ filament: 1, at: [x, 0, 0] as [number, number, number] });
  const plates = [
    { name: 'Painted', seconds: 3600, grams: 10, parts: [{ name: 'All of it', mesh: painted('8'), ...at(0) }, { name: 'A quarter', mesh: painted('00083'), ...at(10) }, { name: 'A corner', mesh: painted('8002'), ...at(20) }] },
    { name: 'Clear', seconds: 1800, grams: 2.5, parts: [{ name: 'Lens', mesh: ball3mf(5), filament: 3, at: [0, 0, 0] as [number, number, number] }] },
    { name: 'Nothing on it', parts: [] },
  ];
  const file = makeBambu('Lantern', filaments, plates, { 'Auxiliaries/Guide/How to build it.pdf': 'x', 'Auxiliaries/.thumbnails/small.png': PICTURE, 'Auxiliaries/Model Pictures/front.jpg': 'x' });
  const { text, ...rest } = await open('lantern.3mf', file);
  assert.deepEqual(rest, { kind: 'model', show: 'model', title: 'Lantern', facts: '2 plates · 4 parts · Bambu Lab P2S · PLA · PETG · TPU · 1 h 30 min · 12.5 g', note: 'Also in it: How to build it.pdf' });
  for (const word of ['Painted', 'A quarter', 'Lens', 'How to build it.pdf', 'front.jpg']) assert.ok(text.includes(word), word);
  assert.ok(!text.includes('small.png'));
  const model = await shapes('lantern.3mf', file);
  assert.deepEqual(model.plates, [{ name: 'Painted', facts: '1 h 0 min · 10 g', size: { from: [0, 0, 0], to: [24, 4, 0] } }, { name: 'Clear', facts: '30 min · 2.5 g', size: { from: [295, -5, 0], to: [305, 5, 10] } }]);
  assert.deepEqual(model.legend, [{ name: 'Bambu PLA Basic', color: '#ffffff' }, { name: 'Bambu PLA Matte', color: '#ff0000' }, { name: 'Bambu PETG Translucent', color: '#e4e4e4' }]); // Nothing uses the last one.
  const area = (p: number[], from: number, to: number) => { let sum = 0; for (let i = 0; i < p.length; i += 9) if (p[i]! >= from && p[i]! < to) sum += Math.abs((p[i + 3]! - p[i]!) * (p[i + 7]! - p[i + 1]!) - (p[i + 6]! - p[i]!) * (p[i + 4]! - p[i + 1]!)) / 2; return sum; };
  const [red, white] = ['#ff0000', '#ffffff'].map((color) => model.parts.find((p: any) => p.color === color && p.plate === 0).points as number[]);
  assert.deepEqual([[0, 9], [10, 19], [20, 29]].map(([from, to]) => [area(red!, from!, to!), area(white!, from!, to!)]), [[8, 0], [2, 6], [2, 6]]);
  // Codes that stop too early, or never do, don't stop the rest.
  for (const code of ['3', 'F', '3'.repeat(5000)]) assert.equal((await open('odd.3mf', makeBambu('Odd', filaments, [{ name: 'a', parts: [{ name: 'a', mesh: painted(code), ...at(0) }] }]))).show, 'model');
});

test('G-code: what is printed, layer by layer, without the line that cleans the nozzle', async () => {
  assert.deepEqual(await open('square.gcode', GCODE), { kind: 'model', show: 'model', text: 'PETG\ngenerated by PrusaSlicer 2.9.2', facts: '20 × 20 × 0.4 mm · 2 layers · 1 h 2 min · 12.3 g · PETG' });
  const { parts: [lines], legend } = await shapes('square.gcode', Buffer.from(GCODE));
  assert.deepEqual([lines.layers, legend.map((l: any) => l.name)], [[12, 22], ['Outer wall', 'Infill', 'Other']]);
  // For a milling machine, with half a circle.
  const cut = await open('cut.nc', 'G20 G90\nG0 X1 Y0 Z1\nG1 Z-1 F10\nG1 X2\nG2 X4 Y0 I1 J0\n');
  assert.match(cut.facts!, /^76\.2 × 25\.\d+ × 50\.8 mm$/);
});

test('CAD files that only their own program can read show the picture that came with them', async () => {
  const dwg = Buffer.concat([Buffer.from('AC1032\0\0\0\0\0\0\0'), Buffer.alloc(200)]);
  dwg.writeUInt32LE(100, 13);
  Buffer.from('1f256d07d43628289d57ca3f9d44102b', 'hex').copy(dwg, 100);
  dwg.writeUInt8(1, 120);
  dwg.writeUInt8(6, 121);
  dwg.writeUInt32LE(dwg.length, 122);
  dwg.writeUInt32LE(PICTURE.length, 126);
  const page = await open('plan.dwg', Buffer.concat([dwg, PICTURE]));
  assert.ok(page.html!.includes(PICTURE.toString('base64')));
  assert.match(page.note!, /small picture that came with the file/);
  assert.deepEqual([(await open('part.sldprt', 'nothing')).show, (await open('house.skp', Buffer.concat([Buffer.from('SketchUp'), PICTURE]))).show], ['none', 'page']);
});

test('what a file is, when its name is wrong', async () => {
  for (const [name, data, expected] of [['plan', makeDxf({ model: dxfLine(0, 0, 1, 1) }), 'plan.dxf'], ['part', makeStep([1, 1, 1], 'x'), 'part.step'], ['foot', makeStl([1, 1, 1], 'x'), 'foot.stl'], ['drawing', 'AC1032 and so on', 'drawing.dwg'], ['download', makePdf('x'), 'download.pdf'], ['old.doc', '{\\rtf1 hello}', 'old.doc.rtf'], ['9f3a', makeWord(paragraph('x')), '9f3a.docx'], ['plan.DOCX', makeWord(paragraph('x')), 'plan.DOCX'], ['notes', 'hello', 'notes'],
    ['export.xls', '<html><table><tr><td>1</td></tr></table></html>', 'export.xls.html'], ['new.doc', makeWord(paragraph('x')), 'new.doc.docx'], ['old.docx', makeMessage({ subject: 'x', from: ['a', 'b@c.d'] }), 'old.docx.doc'], ['mail.msg', makeMessage({ subject: 'x', from: ['a', 'b@c.d'] }), 'mail.msg']] as const) assert.equal(await nameFor(name, Buffer.from(data)), expected);
});

test('nothing in a page can run or send, whatever it was made from', async () => {
  for (const html of HOSTILE) {
    for (const [name, data] of [['a.html', `<p>before</p>${html}`], ['a.eml', mail(`<p>before</p>${html}`)], ['a.md', `before\n\n${html}`], ['a.csv', `before,"${html.replace(/"/g, '""')}"`], ['a.docx', makeWord(paragraph(`before${html}`))], ['a.xlsx', makeExcel([{ name: html.slice(0, 30), rows: [['before', html]] }])], ['a.ics', CALENDAR.replace('Roof', `before ${html}`)], ['a.vcf', CONTACTS.replace('Ann', `before ${html}`)]] as const) {
      const page = (await open(name, data)).html!;
      assert.doesNotMatch(page, DANGEROUS, `${name}: ${html}`);
      assert.match(page, /before/, `${name}: ${html}`);
    }
  }
});

test('small files that ask for endless work are stopped', async () => {
  const again = (n: number, inside: string) => `0|INSERT|2|${inside}|10|1|20|1|`.repeat(n);
  const blocks = Object.fromEntries(Array.from({ length: 12 }, (_, i) => [`B${i}`, i ? again(10, `B${i - 1}`) : dxfLine(0, 0, 1, 1)]));
  const objects = Array.from({ length: 14 }, (_, i) => `<object id="${i}">${i ? `<components>${`<component objectid="${i - 1}"/>`.repeat(10)}</components>` : mesh3mf([1, 1, 1])}</object>`).join('');
  const files: Record<string, Buffer | string> = {
    'itself.dxf': makeDxf({ blocks: { A: dxfLine(0, 0, 1, 1) + again(2, 'A') }, model: again(1, 'A') }), 'blocks.dxf': makeDxf({ blocks, model: again(1, 'B11') }), 'grid.dxf': makeDxf({ blocks, model: '0|INSERT|2|B0|70|32000|71|32000|44|1|45|1|' }),
    'turns.dxf': makeDxf({ model: '0|ARC|10|0|20|0|40|1|50|0|51|1e300|' }), 'itself.3mf': make3mf('<object id="1"><components><component objectid="1"/><component objectid="1"/></components></object>', '<item objectid="1"/>'), 'parts.3mf': make3mf(objects, '<item objectid="13"/>'),
    'deep.3mf': make3mf('<a>'.repeat(300_000), ''), 'large.3mf': make3mf('', '', { 'Metadata/x.config': Buffer.alloc(410_000_000) }), 'claims.off': 'OFF\n4000000000 4000000000 0\n0 0 0\n', 'claims.ply': 'ply\nformat binary_little_endian 1.0\nelement nothing 4000000000\nelement vertex 1\nproperty float x\nend_header\n1234',
  };
  for (const [name, file] of Object.entries(files)) {
    const started = performance.now();
    await read(name, Buffer.from(file)).catch((e) => assert.ok(e instanceof Error));
    assert.ok(performance.now() - started < 10_000, `${name} took ${performance.now() - started} ms`);
  }
});

test('damaged files are errors, and never hang', async (t) => {
  for (const say of ['log', 'error', 'warn'] as const) t.mock.method(console, say, () => {}); // The HEIC decoder says a lot.
  const whole: Record<string, Buffer> = {
    'a.docx': makeWord(paragraph('hello')), 'a.xlsx': makeExcel([{ name: 'a', rows: [['x', 1]] }]), 'a.pptx': makeSlides([{ lines: ['x'] }]), 'a.pdf': makePdf('hello'), 'a.eml': Buffer.from(mail('<p>x</p>')),
    'a.ics': Buffer.from(CALENDAR), 'a.vcf': Buffer.from(CONTACTS), 'a.heic': HEIC, 'a.tiff': await sharp({ create: { width: 20, height: 20, channels: 3, background: '#123' } }).tiff().toBuffer(), 'a.rtf': Buffer.from('{\\rtf1\\ansi{\\b hello}\\par x}'),
  };
  Object.assign(whole, { 'a.dxf': makeDxf({ blocks: { A: dxfLine(0, 0, 1, 1) }, model: `${dxfLine(0, 0, 9, 9)}0|INSERT|2|A|10|1|20|1|70|3|71|3|44|2|45|2|0|ARC|10|0|20|0|40|5|50|10|51|90|`, sheets: { One: dxfText('x') } }), 'a.stl': makeStl([1, 2, 3]), 'b.stl': makeStl([1, 2, 3], 'x'), 'a.3mf': make3mf(`<object id="1">${mesh3mf([1, 2, 3])}</object>`, '<item objectid="1"/>'), 'a.gcode': Buffer.from(GCODE) });
  let seed = 7;
  const random = (n: number) => { seed = (seed * 48271) % 2147483647; return seed % n; };
  for (const [name, file] of Object.entries(whole)) {
    for (let i = 0; i < 100; i++) {
      const damaged = Buffer.from(i % 4 ? file : file.subarray(0, random(file.length)));
      for (let j = 0; j < 1 + random(8) && damaged.length; j++) damaged[random(damaged.length)] = random(256);
      const started = performance.now();
      try { await read(name, damaged); } catch (e) { assert.ok(e instanceof Error, `${name} ${i}`); }
      assert.ok(performance.now() - started < 3000, `${name} ${i} took ${performance.now() - started} ms`);
    }
  }
});

test('the password comes off an old PowerPoint file, and off its pictures', () => {
  // From RFC 6229 and the usual examples.
  assert.equal(rc4(Buffer.from('Key'))(Buffer.from('Plaintext')).toString('hex'), 'bbf316e8d940af0ad3');
  assert.equal(rc4(Buffer.from('0102030405', 'hex'))(Buffer.alloc(16)).toString('hex'), 'b2396305f03dc027ccc3524a0a1118a8');
  const slides = readFileSync(new URL('demo-old/How a water wheel works.ppt', import.meta.url));
  const PNG = Buffer.from('\x89PNG\r\n', 'latin1');
  for (const bits of [40, 56, 128]) {
    const file = lockOldSlides(slides, 'sésame', bits);
    for (const secret of [PNG, Buffer.from('pushes the paddles', 'utf16le')]) assert.deepEqual([slides.includes(secret), file.includes(secret)], [true, false]);
    assert.equal(unlockSlides(file, 'sesame'), undefined);
    const open = CFB.read(unlockSlides(file, 'sésame')!, { type: 'buffer' });
    const stream = (name: string) => Buffer.from(CFB.find(open, name)!.content as Uint8Array);
    assert.ok(stream('/PowerPoint Document').includes(Buffer.from('pushes the paddles', 'utf16le')));
    assert.ok(stream('/Pictures').equals(Buffer.from(CFB.find(CFB.read(slides, { type: 'buffer' }), '/Pictures')!.content as Uint8Array)));
    assert.equal(stream('/Current User').readUInt32LE(12), 0xe391c05f);
  }
  const damaged = lockOldSlides(slides, 'a');
  damaged.writeUInt32LE(0x660e, damaged.indexOf(Buffer.from('0168000004800000', 'hex')));
  assert.throws(() => unlockSlides(damaged, 'a'), /isn't supported/);
});

test('unlocked files are kept for a while, and not too many of them', (t) => {
  t.mock.timers.enable({ apis: ['Date', 'setInterval'] });
  const file = (id: string, size = 10) => ({ id, type: 'application/pdf' as const, data: Buffer.alloc(size) });
  const five = new Unlocked(5, 100);
  const a = five.add(file('a'));
  t.mock.timers.tick(4 * 60_000);
  assert.ok(five.get('a', a)); // Now it's five minutes again.
  t.mock.timers.tick(4 * 60_000);
  assert.ok(five.get('a', a, true)); // Only looking whether it's there doesn't change that.
  t.mock.timers.tick(61_000);
  assert.equal(five.get('a', a), undefined);

  const [b, c, d] = [five.add(file('b', 40)), five.add(file('c', 40)), five.add(file('d', 10))];
  assert.ok(five.get('b', b)); // So c is the one nobody looked at for longest.
  const e = five.add(file('e', 40));
  assert.deepEqual([b, c, d, e].map((key, i) => !!five.get('bcde'[i]!, key)), [true, false, true, true]);
  const large = five.add(file('large', 500)); // More than there's room for, but the only one then.
  assert.deepEqual([!!five.get('large', large), !!five.get('e', e)], [true, false]);
  five.lock('large');
  assert.equal(five.get('large', large), undefined);

  const once = new Unlocked(0);
  const f = once.add(file('f'));
  assert.ok(once.get('f', f, true));
  assert.ok(once.get('f', f));
  assert.equal(once.get('f', f), undefined);
  for (const wrong of ['soon', '-1', '9999']) assert.throws(() => new Unlocked(Number(wrong)), /UNLOCKED_MINUTES/);
});
