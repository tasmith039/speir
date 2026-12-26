// Makes the files of a small shop, to show this example with. They're the same every time, so saving them again changes nothing.
//
//     node demo.ts /tmp/shop && READ_ONLY=1 node app.ts /tmp/shop
//     node demo.ts /tmp/shop --fresh      also removes the files that Speir has from an older demo
import { mkdir, utimes, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { Speir } from '../../node/src/index.ts'; // In your own app: from '@sneakykiwi/speir'
import { cap, lines, MORE, PASSWORDS, pdf, shelf, tube, walls } from './demo-more.ts';
import { thread } from './demo-thread.ts';
import { FIELDS, INDEX, type Saved } from './record.ts';
import { dxfText, makeDxf, makeExcel, makeMessage, makeSlides, makeWord, paragraph } from './sample.ts';

const PRODUCTS: [title: string, category: string, price: number, stock: number][] = [
  ['Wireless Mechanical Keyboard', 'Electronics', 89, 34], ['Wireless Keyboard and Mouse', 'Electronics', 39.99, 61], ['Folding Wireless Keyboard', 'Electronics', 45, 12],
  ['Split Keyboard', 'Electronics', 129, 0], ['Piano Keyboard', 'Music', 149, 0], ['Keyboard Wrist Rest', 'Office', 19.5, 88], ['Wireless Keypad', 'Electronics', 29, 40],
  ['Wireless Headphones', 'Electronics', 119, 27], ['Water Bottle', 'Kitchen', 24, 140], ['Lunch Box', 'Kitchen', 18, 75], ['Chef Knife', 'Kitchen', 79, 22], ['Paring Knife', 'Kitchen', 12, 54],
  ['Bread Knife', 'Kitchen', 27, 0], ['Travel Telescope', 'Outdoors', 139, 9], ['Telescope for Beginners', 'Outdoors', 189, 16], ['Star Atlas', 'Books', 32, 45], ['Toy Telescope', 'Toys', 15, 31],
];

const telescope = `solid Travel Telescope\n${[
  tube([-150, 0, 230], [130, 0, 330], 28), tube([130, 0, 330], [170, 0, 344.3], 34), tube([-150, 0, 230], [-195, 0, 213.9], 14), tube([-60, 0, 305], [30, 0, 337], 8),
  tube([0, 0, 283], [0, 0, 225], 12), tube([0, 0, 240], [0, 0, 215], 24, 18),
  ...[0, 1, 2].map((i) => tube([0, 0, 225], [150 * Math.cos(i * 2.0944), 150 * Math.sin(i * 2.0944), 0], 9, 6)),
].join('')}endsolid\n`;

/** Each file, and the day it's from. */
const FILES: Record<string, [day: string, data: string | Buffer]> = {
  ...MORE,
  'Welcome.md': ['2026-12-20', `# Welcome to the shop's files

These are the files of a small shop that doesn't exist: mail, sheets, drawings, 3D parts and more. **Search for something**, then open what you find. No other program is needed.

| Try | It finds |
| --- | --- |
| \`wirless keybord\` | "wireless keyboard", in spite of the typos |
| \`telescope\` | emails, the stock list, a 3D part, the floor plan and others |
| \`cracked\` | a long email with replies inside replies, pictures and files |
| \`wages\` | a workbook with a password. The page tells you what it is |
| \`order form\` | workbooks with a macro |
| \`business plan\` | slides from 2007, with a password |
| \`window planets\` | a Bambu Lab project with four plates and painted colors |
| \`tele\` | "telescope", while you're still typing |
| \`Ann Lee\` | everything from or about a person |

**Narrow it down** with the choices next to the results: by type, year, size or person, or to files with attachments, a password or macros. Some records are only made up to fill the index, and say so. *A file*, under *Has*, leaves them out.

How does it find things that fast? *How search works*, at the top, explains it with three short animations. *Settings* lets you change what comes first, and shows what that does. Only you see your changes.
`],
  'Telescope order.eml': ['2026-12-14', lines('From: Ann Lee <ann@example.com>', 'To: Shop <orders@example.com>', 'Subject: Is the travel telescope still in stock?', 'Date: Mon, 14 Dec 2026 09:12:00 +0000', 'MIME-Version: 1.0', 'Content-Type: text/html; charset=utf-8', '',
    '<p>Hello,</p><p>I\'d like <b>two travel telescopes</b> and a star atlas, as a stargazing gift for my nieces. Can they be here before the 24th?</p><p>And does the lens cap come with it, or do I need to order that too?</p><p>Thank you,<br>Ann Lee</p>')],
  'RE Keyboards for the office.msg': ['2026-12-09', makeMessage({ subject: 'RE: Keyboards for the office', from: ['Omar Reyes', 'omar@example.com'], to: [['Shop', 'orders@example.com']], sent: new Date('2026-12-09T14:30:00Z'),
    html: '<p>Hi,</p><p>We\'ll take <b>12 wireless mechanical keyboards</b> and 12 wrist rests. Please send the invoice to our office.</p><p>Is the split keyboard coming back? Three people asked for it.</p><p>Omar</p>' })],
  'Stock and prices.xlsx': ['2026-12-18', makeExcel([
    { name: 'Stock', rows: [['Product', 'Category', 'Price', 'In stock'], ...PRODUCTS] },
    { name: 'To order', rows: [['Product', 'How many', 'From'], ...PRODUCTS.filter((p) => !p[3]).map(([title], i) => [title, 20 + i * 10, ['Keyforge', 'Tonewell', 'Hearthly'][i]!])] },
  ])],
  'Orders December.csv': ['2026-12-19', lines('Order,Date,Customer,Product,Total', '1041,2026-12-02,Mia Novak,Chef Knife,79.00', '1042,2026-12-09,Omar Reyes,Wireless Mechanical Keyboard,1068.00', '1043,2026-12-09,Omar Reyes,Keyboard Wrist Rest,234.00', '1044,2026-12-14,Ann Lee,Travel Telescope,278.00', '1045,2026-12-14,Ann Lee,Star Atlas,32.00', '1046,2026-12-17,Jon Berg,Water Bottle,48.00')],
  'Buying guide.docx': ['2026-11-28', makeWord([
    paragraph('Which telescope should I buy?', 'Heading1'), paragraph('A big lens matters more than a big number on the box. It collects more light, and light is what shows you the rings of Saturn.'),
    paragraph('For the first night', 'Heading2'), paragraph('The Telescope for Beginners stands on a table and needs no tools. Point it at the Moon first.'),
    paragraph('For a trip', 'Heading2'), paragraph('The Travel Telescope fits in a backpack with its steel tripod. Take the Star Atlas along: it works without a phone.'),
  ].join(''))],
  'Spring plans.pptx': ['2026-12-11', makeSlides([
    { lines: ['Plans for spring', 'New shelves by the window', 'A stargazing evening in March', 'Split keyboards are back'], notes: 'Start with the window: everybody has seen the drawing by now.' },
    { lines: ['A stargazing evening', 'Saturday, March 13, from 8 pm', 'Four telescopes to try', 'Hot chocolate for everyone'], notes: 'Ask Ann Lee whether her nieces want to come.' },
  ])],
  'Invoice 1042.pdf': ['2026-12-10', pdf('Invoice 1042', '', 'To: Omar Reyes', 'Date: December 10, 2026', '', '12 x Wireless Mechanical Keyboard     1,068.00', '12 x Keyboard Wrist Rest                      234.00', '', 'Total: 1,302.00', '', 'Thank you! Please pay within 30 days.')],
  'Floor plan.dxf': ['2026-10-05', makeDxf({ model: walls([0, 0], [55, 0]) + walls([67, 0], [120, 0], [120, 80], [0, 80], [0, 0]) + walls([80, 80], [80, 50], [92, 50]) + walls([104, 50], [120, 50])
    + shelf(6, 62, 60, 12, 'Keyboards and headphones') + shelf(6, 34, 44, 12, 'Kitchen') + shelf(6, 10, 34, 12, 'Telescopes') + shelf(82, 10, 30, 14, 'Counter') + dxfText('Storage', 92, 64) + dxfText('Door', 57, 3) })],
  'Travel telescope.stl': ['2026-09-21', telescope],
  'Lens cap.gcode': ['2026-09-22', cap()],
  'Winter sky.svg': ['2026-11-30', `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 640 420"><rect width="640" height="420" fill="#0d2b33"/><g stroke="#a9c2c4" stroke-opacity=".5"><path fill="none" d="M250 90L300 200L322 208L344 216L390 310M390 110L344 216M300 200L262 300M250 90L390 110M262 300L390 310"/></g><g fill="#f2efe4"><circle cx="250" cy="90" r="7" fill="#ff7d63"/><circle cx="390" cy="110" r="4"/><circle cx="300" cy="200" r="4"/><circle cx="322" cy="208" r="4"/><circle cx="344" cy="216" r="4"/><circle cx="262" cy="300" r="4"/><circle cx="390" cy="310" r="7"/>${Array.from({ length: 70 }, (_, i) => `<circle cx="${(i * 197) % 640}" cy="${(i * 113) % 420}" r="${1 + (i % 3) / 2}" opacity=".5"/>`).join('')}</g><g fill="#f2efe4" font-family="sans-serif" font-size="16"><text x="170" y="84">Betelgeuse</text><text x="404" y="316">Rigel</text><text x="24" y="396">Orion, January, 9 pm</text></g></svg>`],
  'Stargazing evening.ics': ['2026-12-11', lines('BEGIN:VCALENDAR', 'VERSION:2.0', 'PRODID:-//Shop//EN', 'BEGIN:VEVENT', 'UID:stargazing-2027@example.com', 'DTSTAMP:20261211T090000Z', 'DTSTART:20270313T200000Z', 'DTEND:20270313T223000Z', 'SUMMARY:Stargazing evening', 'LOCATION:The field behind the shop', 'DESCRIPTION:Four telescopes to try. Bring a warm coat.', 'ORGANIZER;CN=Mia Novak:mailto:mia@example.com', 'ATTENDEE;CN=Ann Lee:mailto:ann@example.com', 'END:VEVENT', 'END:VCALENDAR')],
  'Ann Lee.vcf': ['2026-12-14', lines('BEGIN:VCARD', 'VERSION:3.0', 'FN:Ann Lee', 'N:Lee;Ann;;;', 'EMAIL:ann@example.com', 'NOTE:Bought two telescopes for her nieces', 'END:VCARD')],
};

FILES['RE Order 1047 the lens cap is cracked.eml'] = ['2026-12-23', await thread([
  { name: 'Invoice 1047.pdf', type: 'application/pdf', data: pdf('Invoice 1047', '', 'To: zoe@example.com', 'Date: December 23, 2026', '', '1 x Lens cap, printed, orange     0.00', '', 'Total: 0.00', '', 'Replaces a part that came broken.') },
  { name: 'Lens cap 68 mm.gcode', type: 'text/x-gcode', data: FILES['Lens cap.gcode']![1] },
  { name: 'Packing list −20 °C.csv', type: 'text/csv; charset=utf-8', data: lines('Item,How many,Why', 'Lens cap,1,The orange one', 'Spare batteries,4,Cold empties them. Keep them in a pocket', 'Thin gloves,1,To turn the screws', 'Star Atlas,1,It works without a phone', 'Hot chocolate,2,') },
])];

const [folder, fresh] = process.argv.slice(2);
if (!folder) throw new Error('Say where to put the files: node demo.ts folder');
if (fresh === '--fresh') {
  const speir = new Speir(process.env.SPEIR_URL, { password: process.env.SPEIR_PASSWORD });
  await speir.ready();
  await speir.index<Saved>(INDEX, FIELDS).deleteWhere({ made: { not: true } }, { refresh: true }); // Not the records of demo-records.ts.
}
await mkdir(folder, { recursive: true });
for (const [name, [day, data]] of Object.entries(FILES)) {
  await writeFile(join(folder, name), data);
  const date = new Date(`${day}T10:00:00Z`);
  await utimes(join(folder, name), date, date);
}
// For the app, with DEMO_PASSWORDS. It leaves out files whose name starts with a dot.
await writeFile(join(folder, '.passwords.json'), JSON.stringify(PASSWORDS));
console.log(`Made ${Object.keys(FILES).length} files in ${folder}`);
