import assert from 'node:assert/strict';
import { test } from 'node:test';
import { readMessage } from './outlook.ts';
import { DANGEROUS, HOSTILE, makeMessage, PICTURE } from './sample.ts';

const from: [string, string] = ['Ann Lee', 'Ann@Example.com'];

test('who, when, the words and the attachments', () => {
  const m = readMessage(makeMessage({ subject: 'Café plans', from, to: [['Bo', 'bo@example.com']], bcc: [['Cy', 'cy@example.com']], sent: new Date('2026-05-04T10:00:00Z'), text: 'See you\r\nthere', files: [{ name: 'menu.pdf', data: Buffer.alloc(300) }] }));
  assert.deepEqual(m, {
    title: 'Café plans', from: { name: 'Ann Lee', email: 'Ann@Example.com' }, to: [{ name: 'Bo', email: 'bo@example.com' }], cc: [],
    people: ['ann@example.com', 'bo@example.com'], date: '2026-05-04T10:00:00.000Z', text: 'See you\nthere', attachments: [{ name: 'menu.pdf', size: 300 }],
  });
});

test('HTML, on its own or packed in RTF, with its styles, links and pictures', () => {
  const html = '<html><head><title>Not this</title><style>p.MsoNormal { margin: 0 }</style></head><body><p class="MsoNormal" style="color:red">Hi {Bo} ünï 你好 😀 <a href="https://example.com/a?b=1&amp;c=2">link</a></p><img src="cid:pic@1" width="2" onload="x()"></body></html>';
  for (const how of [{ html }, { packed: html }]) {
    const m = readMessage(makeMessage({ subject: 'x', from, ...how, files: [{ name: 'a.png', data: PICTURE, id: 'pic@1' }, { name: 'b.png', data: PICTURE, id: 'not-used' }] }));
    assert.equal(m.html, `<style>p.MsoNormal { margin: 0 }</style><p class="MsoNormal" style="color:red">Hi {Bo} ünï 你好 😀 <a href="https://example.com/a?b=1&amp;c=2" target="_blank" rel="noopener noreferrer">link</a></p><img width="2" src="data:image/png;base64,${PICTURE.toString('base64')}" />`);
    assert.equal(m.text, 'Hi {Bo} ünï 你好 😀 link');
    assert.deepEqual(m.attachments.map((a) => a.name), ['b.png']); // The one in the text isn't an attachment to the reader.
  }
});

test('nothing in the HTML can run or send', () => {
  for (const html of HOSTILE) {
    const m = readMessage(makeMessage({ subject: 'x', from, html: `<p>before</p>${html}<p>after</p>` }));
    assert.doesNotMatch(m.html!, DANGEROUS, html);
    assert.match(m.html!, /before/, html);
  }
});

test('other files are errors, and damaged ones never hang', () => {
  assert.throws(() => readMessage(Buffer.from('hello')), /isn't an Outlook/);
  assert.throws(() => readMessage(Buffer.alloc(0)), /isn't an Outlook/);
  // Compressed RTF that says it's 2 GB.
  const huge = makeMessage({ subject: 'x', from, text: 'still here', packed: '<p>Hello</p>' });
  huge.writeUInt32LE(0x7fffffff, huge.indexOf('MELA') - 8);
  huge.write('LZFu', huge.indexOf('MELA'), 'latin1');
  assert.deepEqual([readMessage(huge).html, readMessage(huge).text], [undefined, 'still here']);
  const whole = makeMessage({ subject: 'x', from, to: [['Bo', 'bo@example.com']], packed: '<p>Hello</p>', files: [{ name: 'a.png', data: PICTURE, id: 'a' }] });
  let seed = 7;
  const random = (n: number) => { seed = (seed * 48271) % 2147483647; return seed % n; };
  for (let i = 0; i < 2000; i++) {
    const damaged = Buffer.from(i % 4 ? whole : whole.subarray(0, random(whole.length)));
    for (let j = 0; j < 1 + random(8) && damaged.length > 8; j++) damaged[8 + random(damaged.length - 8)] = random(256);
    const started = performance.now();
    try { readMessage(damaged); } catch (e) { assert.ok(e instanceof Error); }
    assert.ok(performance.now() - started < 1000, `damaged file ${i} took ${performance.now() - started} ms`);
  }
});
