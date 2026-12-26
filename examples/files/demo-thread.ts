// A long email for demo.ts, made the way real ones are: replies inside replies, from programs that each quote in their
// own way, with pictures between the words, files, another message attached, and names that aren't in ASCII.
import sharp from 'sharp';

type File = { name: string; type: string; data: Buffer | string };

const base64 = (data: Buffer | string) => Buffer.from(data).toString('base64').replace(/.{76}/g, '$&\r\n');
/** Names and subjects that aren't in ASCII. */
const word = (s: string) => (/^[\x20-\x7e]*$/.test(s) ? s : `=?UTF-8?B?${Buffer.from(s).toString('base64')}?=`);
const part = (headers: string[], body: string) => `${headers.join('\r\n')}\r\n\r\n${body}`;
const content = (type: string, data: Buffer | string, ...more: string[]) => part([`Content-Type: ${type}`, 'Content-Transfer-Encoding: base64', ...more], base64(data));
const several = (kind: string, name: string, ...parts: string[]) => part([`Content-Type: multipart/${kind}; boundary="${name}"`], `${parts.map((p) => `--${name}\r\n${p}\r\n`).join('')}--${name}--\r\n`);
const attached = ({ name, type, data }: File) => content(type, data, `Content-Disposition: attachment; filename*=UTF-8''${encodeURIComponent(name)}`);
const inside = (id: string, type: string, data: Buffer) => content(type, data, `Content-ID: <${id}>`, 'Content-Disposition: inline');

const svg = (width: number, height: number, inner: string) => sharp(Buffer.from(`<svg xmlns="http://www.w3.org/2000/svg" width="${width}" height="${height}" viewBox="0 0 ${width} ${height}">${inner}</svg>`));
const WOOD = '<filter id="w"><feTurbulence type="fractalNoise" baseFrequency=".004 .11" numOctaves="4" seed="7"/><feColorMatrix values="0 0 0 0 .32  0 0 0 0 .19  0 0 0 0 .1  0 1.6 0 0 -.45"/></filter><radialGradient id="l" cx=".3" cy=".2" r="1"><stop offset="0" stop-color="#fff" stop-opacity=".28"/><stop offset="1" stop-opacity=".45"/></radialGradient>';
const TABLE = '<rect width="720" height="480" fill="#a9764a"/><rect width="720" height="480" filter="url(#w)"/>';
const LIGHT = '<rect width="720" height="480" fill="url(#l)"/>';
const CAP = '<radialGradient id="c" cx=".35" cy=".3" r=".8"><stop offset="0" stop-color="#5a5f63"/><stop offset="1" stop-color="#17191b"/></radialGradient><filter id="s"><feGaussianBlur stdDeviation="12"/></filter>';
const ridges = (x: number, y: number, r: number, n: number) => Array.from({ length: n }, (_, i) => { const a = (i * 2 * Math.PI) / n; return `M${(x + r * Math.cos(a)).toFixed(1)} ${(y + r * Math.sin(a)).toFixed(1)}L${(x + (r - 12) * Math.cos(a)).toFixed(1)} ${(y + (r - 12) * Math.sin(a)).toFixed(1)}`; }).join('');
const cap = (x: number, y: number, r: number) => `<circle cx="${x + 14}" cy="${y + 20}" r="${r}" opacity=".55" filter="url(#s)"/><circle cx="${x}" cy="${y}" r="${r}" fill="url(#c)"/><path d="${ridges(x, y, r, 72)}" stroke="#000" stroke-opacity=".5" stroke-width="3"/><circle cx="${x}" cy="${y}" r="${r - 22}" fill="none" stroke="#7a8085" stroke-opacity=".5" stroke-width="2"/>`;

const cracked = () => svg(720, 480, `<defs>${WOOD}${CAP}</defs>${TABLE}${cap(350, 235, 165)}<path d="M236 118L268 160L256 188L306 226L298 262L352 300L346 332L392 392" fill="none" stroke="#050505" stroke-width="7" stroke-linejoin="round"/><path d="M239 118L271 160L259 188L309 226L301 262L355 300L349 332L395 392M306 226L352 214L372 226M298 262L262 280" fill="none" stroke="#c9ced1" stroke-opacity=".7" stroke-width="1.6"/><path d="M560 330l34 12-8 26-30-6zM602 250l16 4-6 14z" fill="#24272a"/>${LIGHT}`).jpeg({ quality: 78 }).toBuffer();
const fixed = () => svg(720, 480, `<defs>${WOOD}${CAP}</defs>${TABLE}${cap(235, 235, 140).replace('url(#c)', '#c4602f')}${cap(520, 260, 128)}<path d="M235 135a100 100 0 0 1 100 100" fill="none" stroke="#fff" stroke-opacity=".25" stroke-width="9" stroke-linecap="round"/><path d="M432 168L462 214L452 240L496 268L540 340L560 376" fill="none" stroke="#050505" stroke-width="6"/>${LIGHT}`).jpeg({ quality: 78 }).toBuffer();
/** The rim from the side: as it was, and thicker. */
const sketch = () => svg(640, 220, `<rect width="640" height="220" fill="#fbfaf5"/><path d="M0 20H640M0 60H640M0 100H640M0 140H640M0 180H640M40 0V220M80 0V220M120 0V220M160 0V220M200 0V220M240 0V220M280 0V220M320 0V220M360 0V220M400 0V220M440 0V220M480 0V220M520 0V220M560 0V220M600 0V220" stroke="#cfe0ea"/><g fill="none" stroke="#2b4a63" stroke-width="3" stroke-linejoin="round"><path d="M50 60V160H250V60H242V152H58V60Z"/><path d="M390 60V160H590V60H570V146H410V60Z" fill="#c4602f" fill-opacity=".25"/></g><path d="M285 110H350M338 100L352 110L338 120" fill="none" stroke="#c4602f" stroke-width="4"/><path d="M224 40l22 14M246 54l-4-13M246 54l-13 2" stroke="#b3261e" stroke-width="3" fill="none"/>`).png().toBuffer();
const logo = () => svg(96, 96, '<circle cx="48" cy="48" r="46" fill="#0d2b33"/><path d="M48 14Q51 45 82 48 51 51 48 82 45 51 14 48 45 45 48 14Z" fill="#ff7d63"/>').png().toBuffer();

/** One message as a phone or a web page quotes it, and what it answers. */
const quote = (who: string, day: string, inner: string) => `<div class="gmail_quote"><div>On ${day}, ${who} wrote:</div><blockquote style="margin:0 0 0 .8ex;border-left:2px solid #ccc;padding-left:1ex">${inner}</blockquote></div>`;
/** And as Outlook does it. */
const outlook = (from: string, sent: string, to: string, cc: string, inner: string) => `<div style="border-top:1px solid #b5c4df;padding-top:4px;margin-top:20px"><b>From:</b> ${from}<br><b>Sent:</b> ${sent}<br>${to && `<b>To:</b> ${to}<br>`}${cc && `<b>Cc:</b> ${cc}<br>`}<b>Subject:</b> RE: P-1004: the lens cap is cracked</div><br>${inner}`;
const SIGNED = '<table cellpadding="0" style="margin-top:14px;font-size:13px;color:#555"><tr><td style="padding-right:12px"><img src="cid:logo@example.com" width="48" height="48" alt="Our star"></td><td><b style="color:#0d2b33">Mia Novak</b><br>Projects and repairs<br><a href="mailto:mia@example.com">mia@example.com</a></td></tr></table>';

/** `files` are attached to the last message. */
export async function thread(files: File[]): Promise<Buffer> {
  const first = `<p>Hello,</p><p>The telescope for the balcony of the lighthouse came today and it's wonderful, but <b>the lens cap was cracked in the box</b>. The outside of the parcel looks fine. See the picture:</p>
<p><img src="cid:cracked@example.com" width="420" alt="A black lens cap on a wooden table, with a crack from one side to the other"></p><p>Is there a spare one? The balcony opens for visitors on January 8, and I'd rather not leave an open lens in the salt air.</p><p>Zoë Lindström</p>`;
  const second = `<p>Hi Zoë,</p><p>I'm sorry! You shouldn't get a broken part from us. You can have either of these, for free:</p>
<table border="1" cellpadding="6" style="border-collapse:collapse"><tr style="background:#eef3f5"><th align="left"></th><th align="left">Original cap</th><th align="left">Printed here</th></tr><tr><td>Material</td><td>ABS, black</td><td>PETG, <span style="color:#c4602f">orange</span> or black</td></tr><tr><td>With you by</td><td>January 15</td><td><b>December 30</b></td></tr><tr><td>Rim</td><td>1.2 mm</td><td>3 mm</td></tr></table>
<p>To print one that fits, I need two answers:</p><ol><li>How wide is the front of the tube, on the outside?</li><li>Does it have a groove for the cap to click into?</li></ol>${SIGNED}`;
  const third = `<p>Thank you, that was quick! My answers are below.</p>${quote('Mia Novak &lt;mia@example.com&gt;', 'Mon, Dec 21, 2026 at 11:40', `<p>To print one that fits, I need two answers:</p><ol><li>How wide is the front of the tube, on the outside?</li></ol></blockquote><p style="color:#1a56a8">68 mm, measured twice.</p><blockquote style="margin:0 0 0 .8ex;border-left:2px solid #ccc;padding-left:1ex"><ol start="2"><li>Does it have a groove for the cap to click into?</li></ol></blockquote><p style="color:#1a56a8">No, it's smooth. <b>Orange, please</b>, then I'll find it in the fog &#x1F604;</p><blockquote style="margin:0 0 0 .8ex;border-left:2px solid #ccc;padding-left:1ex">${second}${quote('Zoë Lindström &lt;zoe@example.com&gt;', 'Mon, Dec 21, 2026 at 10:05', first)}`)}`;
  const fourth = `<p>Omar, can you look at this one? The rim of the old cap broke, so I'd like it thicker. My sketch, old and new:</p><p><img src="cid:sketch@example.com" width="480" alt="Two sketches of a cap from the side. The right one has a thicker rim"></p><p>Zoë measured <b>68 mm</b>, without a groove.</p>${SIGNED}${outlook('Zoë Lindström', 'Monday, December 21, 2026 14:22', 'Mia Novak', '', third)}`;
  const fifth = `<p>3 mm is plenty. Two things:</p><ul><li>Make the inside <b>68.4 mm</b>. PETG shrinks a little, and it gets stiff in the cold.</li><li>Print it with the flat side down, then it needs no support.</li></ul><p>The G-code is attached, 38 minutes and 12 grams. <i>Don't</i> use the one from September, that has the thin rim.</p><p>Omar</p>${outlook('Mia Novak', 'Tuesday, December 22, 2026 09:10', 'Omar Reyes', 'Zoë Lindström', fourth)}`;
  const html = `<html><head><style>p{margin:0 0 10px}</style></head><body><p>Hi Zoë,</p><p>It's printed, and it fits the telescope that we have here. Yours is the orange one, next to your old cap:</p>
<p><img src="cid:fixed@example.com" width="420" alt="An orange lens cap next to the cracked black one"></p>
<p>It leaves today, so it should be with you on <b>December 30</b>. I put these with it:</p><ul><li>the invoice, for 0.00, because customs may ask for it</li><li>the G-code, if you ever want to print another</li><li>a list of what to bring for a night on the balcony at &minus;5 °C</li><li>your first message, for our supplier</li></ul><p>Have a wonderful opening, and send us a picture of the first ship!</p>${SIGNED}${outlook('Omar Reyes', 'Tuesday, December 22, 2026 13:47', 'Mia Novak', 'Zoë Lindström', fifth)}</body></html>`;

  const quoted = (text: string) => text.split('\n').map((l) => (l.startsWith('>') ? `>${l}` : `> ${l}`)).join('\n');
  const text = ['Hello,\n\nThe telescope for the balcony of the lighthouse came today and it\'s wonderful, but the lens cap was cracked in the box. Is there a spare one? The balcony opens for visitors on January 8.\n\nZoë Lindström',
    'Hi Zoë,\n\nI\'m sorry! You can have the original cap by January 15, or one that we print here by December 30.\n\n1. How wide is the front of the tube, on the outside?\n2. Does it have a groove for the cap to click into?\n\nMia Novak',
    '1. 68 mm, measured twice.\n2. No, it\'s smooth. Orange, please, then I\'ll find it in the fog.\n\nZoë',
    'Omar, can you look at this one? The rim of the old cap broke, so I\'d like it thicker. Zoë measured 68 mm, without a groove.\n\nMia Novak',
    '3 mm is plenty. Make the inside 68.4 mm: PETG shrinks a little, and it gets stiff in the cold. Print it with the flat side down, then it needs no support.\n\nOmar',
    'Hi Zoë,\n\nIt\'s printed, and it fits the telescope that we have here. Yours is the orange one. It leaves today, so it should be with you on December 30. With it are the invoice, the G-code, a packing list for a night at -5 °C, and your first message, for our supplier.\n\nHave a wonderful opening, and send us a picture of the first ship!\n\nMia Novak'].reduce((before, message) => `${message}\n\n${quoted(before)}`);

  const [broken, orange, drawn, star] = await Promise.all([cracked(), fixed(), sketch(), logo()]);
  const [zoe, mia, omar] = [`${word('Zoë Lindström')} <zoe@example.com>`, 'Mia Novak <mia@example.com>', 'Omar Reyes <omar@example.com>'];
  const start = part([`From: ${zoe}`, 'To: Projects <projects@example.com>', 'Subject: P-1004: the lens cap is cracked', 'Date: Mon, 21 Dec 2026 10:05:00 +0100', 'Message-ID: <1@example.com>', 'MIME-Version: 1.0'],
    '').trimEnd() + `\r\n${several('related', 'first', content('text/html; charset=utf-8', first), inside('cracked@example.com', 'image/jpeg', broken))}`;
  const headers = [`From: ${mia}`, `To: ${zoe}`, `Cc: ${omar}, ${word('Søren Kjær')} <soren@example.com>`, 'Subject: RE: P-1004: the lens cap is cracked', 'Date: Wed, 23 Dec 2026 10:31:00 +0100',
    'Message-ID: <6@example.com>', 'In-Reply-To: <5@example.com>', 'References: <1@example.com> <2@example.com>\r\n <3@example.com> <4@example.com> <5@example.com>', 'X-Priority: 3', 'MIME-Version: 1.0'];
  return Buffer.from(`${headers.join('\r\n')}\r\n${several('mixed', 'all',
    several('related', 'page',
      several('alternative', 'words', content('text/plain; charset=utf-8', text), content('text/html; charset=utf-8', html)),
      inside('fixed@example.com', 'image/jpeg', orange), inside('sketch@example.com', 'image/png', drawn), inside('cracked@example.com', 'image/jpeg', broken), inside('logo@example.com', 'image/png', star)),
    ...files.map(attached),
    part(['Content-Type: message/rfc822', 'Content-Disposition: attachment; filename="P-1004 the lens cap is cracked.eml"'], start))}`);
}
