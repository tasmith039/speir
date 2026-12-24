import assert from 'node:assert/strict';
import { test } from 'node:test';
import sharp from 'sharp';
import { nameFor, type Preview, read } from './read.ts';
import { DANGEROUS, HEIC, HOSTILE, makeExcel, makeMessage, makePdf, makeSlides, makeWord, paragraph, PICTURE, wordPicture } from './sample.ts';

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

test('what a file is, when its name is wrong', async () => {
  for (const [name, data, expected] of [['download', makePdf('x'), 'download.pdf'], ['old.doc', '{\\rtf1 hello}', 'old.doc.rtf'], ['9f3a', makeWord(paragraph('x')), '9f3a.docx'], ['plan.DOCX', makeWord(paragraph('x')), 'plan.DOCX'], ['notes', 'hello', 'notes'],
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

test('damaged files are errors, and never hang', async (t) => {
  for (const say of ['log', 'error', 'warn'] as const) t.mock.method(console, say, () => {}); // The HEIC decoder says a lot.
  const whole: Record<string, Buffer> = {
    'a.docx': makeWord(paragraph('hello')), 'a.xlsx': makeExcel([{ name: 'a', rows: [['x', 1]] }]), 'a.pptx': makeSlides([{ lines: ['x'] }]), 'a.pdf': makePdf('hello'), 'a.eml': Buffer.from(mail('<p>x</p>')),
    'a.ics': Buffer.from(CALENDAR), 'a.vcf': Buffer.from(CONTACTS), 'a.heic': HEIC, 'a.tiff': await sharp({ create: { width: 20, height: 20, channels: 3, background: '#123' } }).tiff().toBuffer(), 'a.rtf': Buffer.from('{\\rtf1\\ansi{\\b hello}\\par x}'),
  };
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
