// The files of demo.ts: eight projects of a small building company that doesn't exist, with about five files of each type.
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import type { Person } from './people.ts';
import type { Project } from './projects.ts';
import { box3mf, boxStl, cap, contact, email, event, lines, message, page, pdf, planet, planets, rtf, shelf, solid, stars, tube, walls, word } from './demo-tools.ts';
import { dxfText, lockOldSlides, makeDxf, makeExcel, makeLocked, makeSlides, makeStep, withMacros } from './sample.ts';

export const PROJECTS: Record<string, Project> = {
  'P-1000': { name: 'Our own office', client: 'Ourselves', city: 'Harbor', lead: 'Mia Novak', status: 'Under way' },
  'P-1001': { name: 'Harbor Library reading room', client: 'City Library', city: 'Harbor', lead: 'Mia Novak', status: 'Under way' },
  'P-1002': { name: 'Riverside School star room', client: 'Riverside School', city: 'Riverside', lead: 'Omar Reyes', status: 'Under way' },
  'P-1003': { name: 'Maple Street Bakery', client: 'Peter Hall', city: 'Harbor', lead: 'Lena Fox', status: 'Under way' },
  'P-1004': { name: 'North Point Lighthouse', client: 'Friends of the Lighthouse', city: 'North Point', lead: 'Mia Novak', status: 'Under way' },
  'P-1005': { name: 'Juniper Creek footbridge', client: 'Town of Juniper', city: 'Juniper', lead: 'Omar Reyes', status: 'Planned' },
  'P-1006': { name: 'Meadow Park playground', client: 'Town of Juniper', city: 'Juniper', lead: 'Lena Fox', status: 'Under way' },
  'P-0412': { name: 'The Old Mill', client: 'Mill Street Trust', city: 'Riverside', lead: 'Omar Reyes', status: 'Finished' },
};

/** Whom the page can show the files as, with VIEW_AS. */
export const PEOPLE: Record<string, Person> = {
  peter: { name: 'Peter Hall', about: 'A client, who only sees his bakery', projects: ['P-1003'] },
  rita: { name: 'Rita Moss', about: 'A client, who only sees her school', projects: ['P-1002'] },
  omar: { name: 'Omar Reyes', about: 'Sees the projects he runs', projects: ['P-1002', 'P-1005', 'P-0412'] },
  mia: { name: 'Mia Novak', about: 'Sees the projects she runs, and the office', projects: ['P-1000', 'P-1001', 'P-1004'] },
  sam: { name: 'Sam Berg', about: 'Started today, and isn\'t on a project yet', projects: [] },
};

/** What to type for the files with a password. The page of the demo shows it. */
export const PASSWORDS: Record<string, string> = { 'Wages 2027.xlsx': 'saturn', 'Bids for the bridge.xlsx': 'jupiter', 'Alarm and keys.docx': 'venus', 'Our offer for the bridge.pptx': 'mars', 'Hourly rates with a macro.xlsm': 'neptune', 'Contract carpenter.doc': 'mercury', 'Cash box 2011.xls': 'uranus', 'Funding plan 2007.ppt': 'pluto' };
const lock = (name: string, file: Buffer) => makeLocked(file, PASSWORDS[name]!);
/** LibreOffice wrote these, because the formats from before 2007 are too much work to write here. It can't lock slides. */
const old = (name: string) => { const file = readFileSync(join(import.meta.dirname, 'demo-old', name)); return name.endsWith('.ppt') && PASSWORDS[name] ? lockOldSlides(file, PASSWORDS[name]) : file; };

const telescope = solid('Travel telescope',
  tube([-150, 0, 230], [130, 0, 330], 28), tube([130, 0, 330], [170, 0, 344.3], 34), tube([-150, 0, 230], [-195, 0, 213.9], 14), tube([-60, 0, 305], [30, 0, 337], 8),
  tube([0, 0, 283], [0, 0, 225], 12), tube([0, 0, 240], [0, 0, 215], 24, 18),
  ...[0, 1, 2].map((i) => tube([0, 0, 225], [150 * Math.cos(i * 2.0944), 150 * Math.sin(i * 2.0944), 0], 9, 6)));

type Files = Record<string, [day: string, data: string | Buffer]>;
/** The files of each project, and the day each is from. No two have the same name. */
export const FILES: Record<string, Files> = {
  'P-1000': {
    // The list starts with the newest, and some meetings are in 2027. This one has to come before them.
    'Welcome.md': ['2027-12-31', `# Welcome to the projects

These are the files of a small building company that doesn't exist: mail, sheets, drawings, 3D parts and more, sorted by **project**. Pick a project on the left to see only its files. The address then says which one, such as \`/?project=P-1002\`, so you can send it to somebody.

Eight projects have real files: **P-1000** to **P-1006**, and **P-0412**, which is from before 2013. *A file*, on the left under *Has*, leaves only those. All other projects are made up to fill the index, and their records say so.

**Search for something**, then open what you find. No other program is needed.

| Try | It finds |
| --- | --- |
| \`star room\` | a project, and files about it |
| \`P-1004\` | a project, by its number |
| \`skylihgt\` | "skylight", in spite of the typo |
| \`telescope\` | emails, a 3D part, a price list and others |
| \`cracked\` | a long email with replies inside replies, pictures and files |
| \`wages\` | a workbook with a password. The page tells you what it is |
| \`order form\` | workbooks with a macro |
| \`funding plan\` | slides from 2007, with a password |
| \`ceiling planets\` | a Bambu Lab project with four plates and painted colors |
| \`Rita Moss\` | everything from or about a person |
| \`Dachfenster\`, \`tempête\` or \`gaviotas\` | a letter in German, an email in French, a list in Spanish |
| \`星座\` or \`الملعب\` | a guide in Japanese, a letter in Arabic |

**Narrow it down** with the other choices on the left: by type, year, size or person, or to files with attachments, a password or macros.

How does it find things that fast? *How search works*, at the top, explains it with three short animations. *Settings* lets you change what comes first, and shows what that does. Only you see your changes.
`],
    'Wages 2027.xlsx': ['2026-12-16', lock('Wages 2027.xlsx', makeExcel([
      { name: 'Wages', rows: [['Name', 'Hours a week', 'An hour', 'A month'], ['Mia Novak', 36, 34.5, 5382], ['Omar Reyes', 36, 33, 5148], ['Lena Fox', 28, 33, 4004]] },
      { name: 'Bonus', rows: [['Name', 'For'], ['Mia Novak', 'The orange lens cap'], ['Omar Reyes', 'Printing it']] },
    ]))],
    'Alarm and keys.docx': ['2026-11-04', lock('Alarm and keys.docx', word('Alarm and keys', 'The alarm starts 60 seconds after the last person leaves. Its code is on the note behind the star map.', 'There are three keys: Mia has one, Omar has one, and the bakery next door keeps the third.', 'If it goes off by mistake, call the number on the box first, and then Mia.'))],
    'Hourly rates with a macro.xlsm': ['2026-11-12', lock('Hourly rates with a macro.xlsm', withMacros(makeExcel([{ name: 'Rates', rows: [['Hours, from', 'Discount, %'], [40, 3], [100, 7], [500, 12]] }]), 'Function Discount(hours As Long) As Double\r\n    If hours >= 500 Then\r\n        Discount = 0.12\r\n    ElseIf hours >= 100 Then\r\n        Discount = 0.07\r\n    ElseIf hours >= 40 Then\r\n        Discount = 0.03\r\n    End If\r\nEnd Function\r\n'))],
    'Time sheet.xlsm': ['2026-12-01', withMacros(makeExcel([{ name: 'Hours', rows: [['Project', 'Who', 'Hours'], ['P-1001', 'Mia Novak', 31], ['P-1002', 'Omar Reyes', 26], ['P-1003', 'Lena Fox', 7]] }]), 'Sub ColorShortWeeks()\r\n    Dim c As Range\r\n    For Each c In Worksheets("Hours").Range("C2:C50")\r\n        If c.Value <> "" And c.Value < 10 Then c.Interior.Color = vbYellow\r\n    Next\r\nEnd Sub\r\n')],
    'Letter with a date.docm': ['2026-11-25', withMacros(word('We can start', 'Dear client,', 'The permit is here, so we can start on the day we agreed on. Please leave the gate open.', 'See you soon, your builders'), 'Sub InsertToday()\r\n    Selection.TypeText Format(Date, "d mmmm yyyy")\r\nEnd Sub\r\n')],
    'Projects and budgets.xlsx': ['2026-12-18', makeExcel([
      { name: 'Projects', rows: [['Project', 'Name', 'Budget', 'Spent', 'Done, %'], ['P-1001', 'Harbor Library reading room', 84000, 51200, 60], ['P-1002', 'Riverside School star room', 26500, 19800, 75], ['P-1003', 'Maple Street Bakery', 61000, 12400, 20], ['P-1004', 'North Point Lighthouse', 118000, 73900, 55], ['P-1005', 'Juniper Creek footbridge', 142000, 3100, 5], ['P-1006', 'Meadow Park playground', 47500, 30600, 70]] },
      { name: 'Late', rows: [['Project', 'Why', 'Days'], ['P-1003', 'The oven is still on a ship', 12], ['P-1004', 'Wind', 9]] },
    ])],
    'Shifts January.xlsx': ['2026-12-15', makeExcel([{ name: 'Shifts', rows: [['Week', 'Library', 'School', 'Bakery', 'Lighthouse'], ...[1, 2, 3, 4].map((w) => [`Week ${w}`, 'Mia', 'Omar', w % 2 ? 'Lena' : 'Lena and Omar', 'Mia'])] }])],
    'House rules.docx': ['2026-09-10', word('House rules', 'Whoever opens the workshop switches on the coffee machine. Whoever closes it switches it off.', 'Dogs are welcome. Muddy boots are not.')],
    'Training new staff.pptx': ['2026-10-27', makeSlides([{ lines: ['Your first day', 'Where the tools are', 'How to use the saw', 'Who to ask'], notes: 'Bring the keys.' }, { lines: ['Three questions before you drill', 'What is behind the wall?', 'Who is under the floor?', 'Is it the right wall?'] }])],
    'Year in review.pptx': ['2026-12-18', makeSlides([{ lines: ['2026 in short', 'Six projects', '312 meters of oak', 'One flooded cellar'], notes: 'Show the picture of the cellar.' }])],
    'Inventory.ics': ['2026-12-01', event('Counting every tool', '20270104T080000Z', '20270104T170000Z', 'The workshop', 'Closed all day. Lunch is on the house.', 'Mia Novak')],
    'Omar Reyes.vcf': ['2026-12-09', contact('Omar Reyes', 'Prints the small parts, and runs P-1002 and P-1005', '+1 555 0104')],
    'Shopping list.txt': ['2026-12-14', lines('Oak screws, 4 x 40', 'Sandpaper, a lot', 'Batteries', 'Coffee')],
    'WiFi for guests.txt': ['2026-09-05', lines('Name: Workshop guests', 'No password. Please be kind to it.')],
    'Office settings.json': ['2026-09-02', '{"name":"The workshop","currency":"EUR","open":{"monday":[7,16],"friday":[7,13]},"languages":["en","de"]}'],
    'Printer profile.json': ['2026-09-20', '{"printer":"The one in the cellar","nozzle":0.4,"filament":"PETG","temperature":{"nozzle":240,"bed":80}}'],
    'About us.html': ['2026-09-03', page('About us', '<p>It began with one ladder and a borrowed drill. <i>We gave the drill back.</i></p>')],
    'Questions and answers.html': ['2026-10-11', page('Questions and answers', '<h2>Do you do small jobs?</h2><p>Yes. The smallest was a cat door.</p><h2>When can you start?</h2><p>Two weeks after the permit is there.</p>')],
    'Fire drill.rtf': ['2026-09-11', rtf('Fire drill', 'Leave everything where it is.', 'Meet at the bakery next door.')],
    'Menu team dinner.rtf': ['2026-12-13', rtf('Team dinner', 'Pumpkin soup', 'Dumplings', 'Ice cream, if the roof is tight by then')],
    'Lost and found.rtf': ['2026-12-07', rtf('Lost and found', 'One glove, blue', 'An umbrella with ducks', 'A very small screwdriver')],
  },

  'P-1001': {
    'Angebot Dachfenster.docx': ['2026-12-11', word('Angebot für das Dachfenster', 'Sehr geehrte Frau Novak,', 'vielen Dank für Ihre Anfrage. Wir liefern ein Dachfenster aus Eichenholz, 120 x 80 cm, das sich auch bei Regen öffnen lässt.', 'Es kostet 890 Euro, und der Einbau dauert zwei Tage. Die Rahmen müssen vorher trocken sein.', 'Mit freundlichen Grüßen', 'Jürgen Weiß, Fensterbau Weiß')],
    'Reading room question.eml': ['2026-12-14', lines('From: Ann Lee <ann@example.com>', 'To: Projects <projects@example.com>', 'Subject: P-1001: can the skylight open?', 'Date: Mon, 14 Dec 2026 09:12:00 +0000', 'MIME-Version: 1.0', 'Content-Type: text/html; charset=utf-8', '',
      '<p>Hello,</p><p>The readers love the drawing. Two of them asked whether <b>the skylight above the reading room</b> can be opened in summer. Can it still be changed before the 24th?</p><p>And does a blind come with it, or do we need to order that too?</p><p>Thank you,<br>Ann Lee, City Library</p>')],
    'Shelves for the reading room.msg': ['2026-12-09', message('Ann Lee', 'ann@example.com', 'P-1001: shelves for the reading room', '2026-12-09', '<p>Hi,</p><p>We\'ll take <b>12 oak shelves</b> and 12 label holders. Please send the invoice to the library, not to me.</p><p>Is there room for the globe? Three people asked for it.</p><p>Ann</p>')],
    'Floor plan reading room.dxf': ['2026-10-05', makeDxf({ model: walls([0, 0], [55, 0]) + walls([67, 0], [120, 0], [120, 80], [0, 80], [0, 0]) + walls([80, 80], [80, 50], [92, 50]) + walls([104, 50], [120, 50])
      + shelf(6, 62, 60, 12, 'Novels') + shelf(6, 34, 44, 12, 'Travel and maps') + shelf(6, 10, 34, 12, 'Children') + shelf(82, 10, 30, 14, 'Desk') + dxfText('Quiet room', 92, 64) + dxfText('Door', 57, 3) + dxfText('Skylight above', 52, 28) })],
    'Shelf wall.dxf': ['2026-10-06', makeDxf({ model: walls([0, 0], [90, 0], [90, 60], [0, 60], [0, 0]) + shelf(4, 40, 82, 14, 'Large books') + shelf(4, 22, 82, 14, 'Novels') + shelf(4, 4, 82, 14, 'Boxes with games') })],
    'Shelf board.step': ['2026-10-20', makeStep([800, 200, 18], 'Shelf board')],
    'Label holder.step': ['2026-10-21', makeStep([70, 40, 5], 'Label holder')],
    'Book end.3mf': ['2026-10-23', box3mf('Book end', [90, 100, 12])],
    'Pen tray.3mf': ['2026-10-23', box3mf('Pen tray', [180, 70, 20])],
    'Reading lamp.stl': ['2026-10-08', solid('Reading lamp', tube([0, 0, 0], [0, 0, 6], 45), tube([0, 0, 6], [0, 0, 170], 5), tube([0, 0, 170], [60, 0, 200], 5), tube([60, 0, 200], [78, 0, 165], 9, 30))],
    'Lamp ring.gcode': ['2026-10-15', cap(40, 55, '52m 30s', '17.10')],
    'Materials and prices.xlsx': ['2026-12-10', makeExcel([
      { name: 'Materials', rows: [['Material', 'For', 'Price', 'How many'], ['Oak shelf, 80 cm', 'Shelf wall', 64, 12], ['Label holder', 'Shelf wall', 4.5, 12], ['Skylight, 120 x 80', 'Roof', 890, 1], ['Reading lamp', 'Desks', 39, 8], ['Cork floor, m²', 'Quiet room', 42, 36]] },
      { name: 'To order', rows: [['Material', 'How many', 'From'], ['Blind for the skylight', 1, 'Copper Windows'], ['Felt pads', 48, 'Tonewell']] },
    ])],
    'Design brief.docx': ['2026-09-14', word('A reading room by the water', 'The library wants a quiet room for forty readers, with daylight from above and a view of the harbor.', 'Nothing may hum: no fans, and no lights that buzz.', 'The shelves are oak, because the old ones were, and nobody complained in ninety years.')],
    'Ideas for the reading room.pptx': ['2026-09-24', makeSlides([{ lines: ['Light from above', 'One skylight, facing north', 'Lamps only on the desks', 'A window seat for two'], notes: 'Show the drawing first. Everybody asks about the window seat.' }, { lines: ['What stays', 'The clock', 'The oak door', 'The ship in the bottle'] }])],
    'Invoice 1042.pdf': ['2026-12-10', pdf('Invoice 1042', '', 'To: City Library, for project P-1001', 'Date: December 10, 2026', '', '12 x Oak shelf, 80 cm      768.00', '12 x Label holder                54.00', '', 'Total: 822.00', '', 'Thank you! Please pay within 30 days.')],
    'Handover library.ics': ['2026-12-11', lines('BEGIN:VCALENDAR', 'VERSION:2.0', 'PRODID:-//Projects//EN', 'BEGIN:VEVENT', 'UID:handover-2027@example.com', 'DTSTAMP:20261211T090000Z', 'DTSTART:20270313T100000Z', 'DTEND:20270313T113000Z', 'SUMMARY:P-1001: handover of the reading room', 'LOCATION:Harbor Library', 'DESCRIPTION:Bring the list of what is left to do. Ann brings the cake.', 'ORGANIZER;CN=Mia Novak:mailto:mia@example.com', 'ATTENDEE;CN=Ann Lee:mailto:ann@example.com', 'END:VEVENT', 'END:VCALENDAR')],
    'Ann Lee.vcf': ['2026-12-14', contact('Ann Lee', 'City Library. Answers mail before nine, and never on Fridays', '+1 555 0105')],
    'Visitors.csv': ['2026-10-31', lines('Day,Visitors,Stayed to read', '2026-10-27,41,12', '2026-10-28,38,15', '2026-10-29,52,19', '2026-10-30,67,24', '2026-10-31,95,40')],
    'Meeting notes library.md': ['2026-11-06', '# Meeting at the library\n\n- [x] The skylight faces north\n- [ ] Ask whether the clock may be repaired\n- [ ] Choose the cork for the floor\n- [ ] A sign with the date of the opening\n'],
  },

  'P-1002': {
    'プラネタリウムの使い方.docx': ['2026-12-08', word('プラネタリウムの使い方', '部屋を暗くしてから、電源を入れてください。', 'レンズには触らないでください。指紋がつくと、星がぼやけます。', '冬の星座はボタン「三」で見ることができます。オリオン座は南の空に出ます。', '電球は熱くなります。交換する前に、十分間待ってください。')],
    'Class visit.eml': ['2026-11-18', email('Rita Moss <rita@example.com>', 'P-1002: a visit with 24 children', '2026-11-18', 'Dear builders,', '', 'My class can\'t wait for the star room. May we come and see how you make the planets, one morning in January?', '', 'Kind regards,', 'Rita Moss, Riverside School')],
    'Price for 30 star maps.msg': ['2026-11-20', message('Rita Moss', 'rita@example.com', 'P-1002: price for 30 star maps', '2026-11-20', '<p>Hello again,</p><p>When the star room opens, every child should get a <i>star map</i>. Is there a price for <b>30</b> of them, and for the telescope by the window?</p><p>Rita Moss</p>')],
    'Star room plan.dxf': ['2026-09-30', makeDxf({ model: walls([0, 0], [70, 0], [70, 50], [45, 50], [45, 65], [0, 65], [0, 0]) + shelf(4, 4, 24, 10, 'Projector') + shelf(40, 4, 26, 10, 'Cushions') + dxfText('Jupiter hangs here', 10, 40) + dxfText('Telescope', 50, 40) })],
    'Ceiling planets.3mf': ['2026-12-12', planets()],
    'Travel telescope.stl': ['2026-09-21', telescope],
    'Table telescope.stl': ['2026-09-22', solid('Table telescope', tube([-90, 0, 90], [90, 0, 140], 24), tube([90, 0, 140], [115, 0, 147], 29), tube([0, 0, 112], [0, 0, 12], 9), tube([0, 0, 0], [0, 0, 12], 55))],
    'Rocket.stl': ['2026-11-07', solid('Rocket', tube([0, 0, 20], [0, 0, 100], 16), tube([0, 0, 100], [0, 0, 135], 16, 0.5), tube([0, 0, 5], [0, 0, 20], 11, 7), ...[0, 1, 2].map((i) => tube([14 * Math.cos(i * 2.0944), 14 * Math.sin(i * 2.0944), 40], [34 * Math.cos(i * 2.0944), 34 * Math.sin(i * 2.0944), 0], 5, 3)))],
    'Winter sky.svg': ['2026-11-30', stars('Orion, January, 9 pm', [[37, 15], [62, 21], [46, 47], [50, 49], [54, 51], [39, 76], [62, 79]], [[0, 2], [2, 3], [3, 4], [4, 6], [1, 4], [2, 5], [0, 1], [5, 6]])],
    'The Big Dipper.svg': ['2026-11-30', stars('The Big Dipper', [[5, 30], [22, 22], [36, 32], [50, 42], [54, 68], [84, 72], [88, 40]], [[0, 1], [1, 2], [2, 3], [3, 4], [4, 5], [5, 6], [6, 3]])],
    'Cassiopeia.svg': ['2026-11-30', stars('Cassiopeia', [[8, 25], [28, 65], [48, 38], [68, 75], [90, 30]], [[0, 1], [1, 2], [2, 3], [3, 4]])],
    'The Swan.svg': ['2026-11-30', stars('The Swan', [[15, 15], [38, 36], [60, 56], [88, 84], [58, 10], [16, 62]], [[0, 1], [1, 2], [2, 3], [4, 1], [1, 5]])],
    'The Lion.svg': ['2026-11-30', stars('The Lion', [[12, 60], [34, 40], [36, 70], [66, 34], [74, 60], [82, 20], [92, 34], [80, 8]], [[0, 1], [0, 2], [2, 4], [1, 3], [3, 4], [3, 5], [5, 6], [5, 7]])],
    'Saturn.png': ['2026-11-15', planet([232, 205, 150], true, 9)],
    'Mars.png': ['2026-11-15', planet([214, 98, 56])],
    'Jupiter.png': ['2026-11-15', planet([226, 184, 142], false, 16)],
    'Neptune.png': ['2026-11-15', planet([72, 118, 226], false, 5)],
    'Moon.png': ['2026-11-15', planet([206, 206, 200])],
    'The planets.pptx': ['2026-12-11', makeSlides([{ lines: ['The planets', 'Four small ones of rock', 'Four large ones of gas and ice', 'And why Pluto isn\'t one'], notes: 'For the class of Rita Moss, on the opening day.' }])],
    'Star room opening.ics': ['2026-12-01', event('P-1002: the star room opens', '20270119T090000Z', '20270119T110000Z', 'Riverside School', '24 children. Hang Jupiter before they come.', 'Rita Moss')],
    'Rita Moss.vcf': ['2026-11-18', contact('Rita Moss', 'Teacher at Riverside School. Comes with 24 children in January', '+1 555 0103')],
    'Moon phases 2027.csv': ['2026-12-02', lines('Month,New moon,Full moon', 'January,7,22', 'February,6,20', 'March,8,22', 'April,6,20')],
    'Telescope data.json': ['2026-09-19', '{"name":"Travel telescope","for":"P-1002, by the window","lens_mm":70,"length_mm":400,"weight_kg":1.9}'],
    'Riddle for the wall.txt': ['2026-11-28', lines('I have rings, but no fingers.', 'I am large, but I would float in your bath.', 'Who am I?')],
  },

  'P-1003': {
    'Le four est en mer.eml': ['2026-12-14', email('Chloé Dubois <chloe@example.com>', 'P-1003 : votre four est en mer', '2026-12-14', 'Bonjour,', '', 'Votre four a quitté Marseille mardi, mais une tempête a retardé le bateau.', 'Il arrivera au port avant Noël. Les deux pétrisseurs voyagent avec lui.', '', 'Avez-vous déjà mesuré la porte ? Le four pèse 640 kilos et ne passe pas par une fenêtre.', '', 'Cordialement,', 'Chloé Dubois')],
    'Where is the oven.eml': ['2026-12-12', email('Peter Hall <peter@example.com>', 'P-1003: where is my oven?', '2026-12-12', 'Hi,', '', 'The oven should have been here on Tuesday. The tracking page has said "on its way" for five days.', '', 'Can you ask them? I can\'t bake on a radiator.', 'Peter Hall')],
    'Oven delivery.msg': ['2026-11-10', message('Hearthly Ovens', 'sales@example.com', 'P-1003: your delivery', '2026-11-10', '<p>Good morning,</p><ul><li>1 deck oven, 640 kg</li><li>2 proofing cabinets</li></ul><p>They arrive on a Tuesday between 8 and 10. Please have four strong people ready.</p>')],
    'Counter.dxf': ['2026-10-07', makeDxf({ model: walls([0, 0], [80, 0], [80, 20], [30, 20], [30, 60], [0, 60], [0, 0]) + shelf(40, 4, 30, 12, 'Till') + dxfText('Bread', 4, 30) + dxfText('Cakes', 4, 50) })],
    'Sign above the door.dxf': ['2026-09-08', makeDxf({ model: walls([0, 0], [120, 0], [130, 15], [120, 30], [0, 30], [0, 0]) + dxfText('BREAD, CAKES, COFFEE', 8, 14) })],
    'Order form.xlsm': ['2026-12-04', withMacros(makeExcel([{ name: 'Order', rows: [['Material', 'How many', 'Price', 'Total'], ['White tile, 10 x 10', 900, 0.8, 720], ['Marble slab', 2, 310, 620]] }]), 'Sub ClearOrder()\r\n    Worksheets("Order").Range("A2:D20").ClearContents\r\nEnd Sub\r\n')],
    'Price labels.docm': ['2026-11-26', withMacros(word('Price labels for the counter', 'Rye bread: 4.20', 'Cinnamon roll: 2.80', 'Coffee: 2.50'), 'Sub BigLetters()\r\n    ActiveDocument.Content.Font.Size = 36\r\nEnd Sub\r\n')],
    'Window screen.pptm': ['2026-11-27', withMacros(makeSlides([{ lines: ['We\'re building!', 'The bakery opens again in March', 'Until then: bread at the market'], notes: 'Runs on the screen in the window, all day.' }]), 'Sub StartAgain()\r\n    ActivePresentation.SlideShowSettings.Run\r\nEnd Sub\r\n')],
    'Costs by month.xlsx': ['2026-12-01', makeExcel([{ name: '2026', rows: [['Month', 'Planned', 'Spent'], ...[2100, 3400, 6900].map((n, i) => [['September', 'October', 'November'][i]!, 4000, n])] }])],
    'Letter to the landlord.docx': ['2026-11-13', word('The chimney', 'Dear Sir or Madam,', 'The chimney behind the oven has a crack from the floor to the ceiling. Please send somebody before we close the wall.', 'Kind regards, Lena Fox')],
    'Offer bakery.pdf': ['2026-09-18', pdf('Offer for project P-1003', '', 'To: Peter Hall', '', 'New counter, floor and chimney.', 'The oven comes from Hearthly.', '', 'Total: 61,000.00, valid until October 31.')],
    'Tiles and paint.csv': ['2026-09-15', lines('What,Color,Square meters,Price', 'Wall tile,white,9,720.00', 'Floor tile,gray,34,1530.00', 'Paint,warm yellow,80,310.00')],
    'Opening hours.md': ['2026-10-20', '# Opening hours while we build\n\n| Day | Open |\n| --- | --- |\n| Monday | closed |\n| Tuesday to Friday | 7 to 11, at the market |\n| Saturday | 7 to 14, at the market |\n\nFrom March, we\'re back in Maple Street.\n'],
    'Peter Hall.vcf': ['2026-12-05', contact('Peter Hall', 'Bakes from 3 am, so call him before noon', '+1 555 0102')],
    'Chimney sweep.ics': ['2026-12-01', event('P-1003: the chimney sweep comes', '20261229T083000Z', '20261229T093000Z', 'Maple Street Bakery', 'Cover the flour first.', 'Peter Hall')],
    'Coaster.gcode': ['2026-10-14', cap(45, 12, '19m 5s', '9.70')],
    'Door stop.step': ['2026-10-19', makeStep([90, 30, 22], 'Door stop')],
    'Radio ad.txt': ['2026-11-22', lines('Do you smell that? Not yet.', 'But from March, Maple Street smells of fresh bread again.')],
    'News from the bakery.html': ['2026-12-01', page('News from the bakery', '<p>We open again in <b>March</b>.</p><ul><li>With a larger oven</li><li>With four tables by the window</li></ul>')],
  },

  'P-1004': {
    'Reparación de la lámpara.md': ['2026-11-24', '# Reparación de la lámpara\n\nLa lámpara del faro ya no gira cuando hace frío. El señor Ibáñez ha revisado el motor:\n\n- [x] Limpiar los engranajes\n- [x] Cambiar dos tornillos oxidados\n- [ ] Traer aceite nuevo la próxima semana\n\n**Ojo:** las gaviotas duermen en la escalera. No hay que despertarlas.\n'],
    'Storm damage.msg': ['2026-12-05', message('Zoë Lindström', 'zoe@example.com', 'P-1004: damage after the storm', '2026-12-05', '<p>Hello,</p><p>The storm took <b>eleven roof tiles</b> and the flag. The lantern is dry. Can somebody look at the roof before the next one comes?</p><p>Zoë Lindström</p>')],
    'Lantern room.dxf': ['2026-10-28', makeDxf({ model: walls(...Array.from({ length: 9 }, (_, i): [number, number] => [40 + 38 * Math.cos(i * Math.PI / 4), 40 + 38 * Math.sin(i * Math.PI / 4)])) + shelf(30, 30, 20, 20, 'Lamp') + dxfText('Door to the balcony', 22, 62) + dxfText('Telescope for visitors', 22, 12) })],
    'Lens cap.gcode': ['2026-09-22', cap()],
    'Battery cover.step': ['2026-10-20', makeStep([42, 60, 3], 'Battery cover')],
    'Phone box.step': ['2026-10-19', makeStep([80, 160, 14], 'Phone box')],
    'Repair plan lighthouse.docx': ['2026-10-08', word('How we repair the lighthouse', 'First the roof, then the stairs, and the paint in spring. Nobody paints in the wind.', 'All 142 steps get a new edge. We start at the top, so that nobody walks over wet glue.', 'The lamp stays on every night.')],
    'Safety on the balcony.pptx': ['2026-11-19', makeSlides([{ lines: ['Before you go outside', 'Wear a harness', 'Hold the rail, not the lamp', 'Above 60 km/h we stay inside'], notes: 'Ask who is afraid of heights. It\'s fine, there is work downstairs.' }])],
    'Inspection report.pdf': ['2026-11-21', pdf('Inspection of the lighthouse', '', 'Project P-1004, November 21, 2026', '', 'Roof: eleven tiles are missing.', 'Stairs: steps 37 to 41 are loose.', 'Lamp: works, and has since 1911.')],
    'Wind by day.csv': ['2026-12-19', lines('Day,Wind in km/h,Did we work outside', '2026-12-14,72,no', '2026-12-15,55,yes', '2026-12-16,38,yes', '2026-12-17,81,no', '2026-12-18,44,yes')],
    'How to clean a lens.md': ['2026-10-12', '# How to clean the large lens\n\n1. **Blow** the dust off. Never wipe a dry lens.\n2. Put *one drop* of cleaner on a soft cloth, not on the glass.\n3. Wipe from the middle to the edge.\n\n> Less is more: a little dust doesn\'t matter to a ship.\n'],
    'Zoë Lindström.vcf': ['2026-10-30', contact('Zoë Lindström', 'Friends of the Lighthouse. Has the key to the lantern room', '+1 555 0106')],
    'Night with the lamp.ics': ['2026-12-01', event('P-1004: a night with the lamp', '20270220T183000Z', '20270220T220000Z', 'North Point Lighthouse', 'Only if the sky is clear. 142 steps, so eat something first.', 'Zoë Lindström')],
    'Lamp log.txt': ['2026-12-19', lines('16:41 lamp on', '19:05 a ship said hello', '23:30 changed the watch', '07:58 lamp off, all well')],
    'Lamp data.json': ['2026-09-19', '{"lamp":"North Point","since":1911,"flash_every_s":15,"seen_from_km":31,"watts":250}'],
    'Visiting the lighthouse.html': ['2026-10-13', page('Visiting the lighthouse', '<table><tr><th>What</th><th>How many</th></tr><tr><td>Steps</td><td>142</td></tr><tr><td>Visitors at a time</td><td>8</td></tr></table>')],
  },

  'P-1005': {
    'Bids for the bridge.xlsx': ['2026-12-03', lock('Bids for the bridge.xlsx', makeExcel([{ name: 'Bids', rows: [['Company', 'For', 'Price', 'Weeks'], ['Granite Steel', 'Beams', 38400, 9], ['Harbor Steel', 'Beams', 41250, 6], ['Cedar Timber', 'Deck', 17900, 4], ['Union Cranes', 'One day with a crane', 5200, 1]] }]))],
    'Our offer for the bridge.pptx': ['2026-11-19', lock('Our offer for the bridge.pptx', makeSlides([
      { lines: ['A bridge over Juniper Creek', '18 meters, for walkers and bicycles', 'Steel beams and a larch deck', 'Open in September 2027'], notes: 'Nobody outside this room knows the price yet.' },
      { lines: ['What it costs', 'Beams and deck: 61,500', 'Foundations: 48,000', 'Everything else: 32,500'], notes: 'The town wants to see this page.' },
    ]))],
    'Question about the creek.eml': ['2026-12-17', email('Søren Kjær <soren@example.com>', 'P-1005: how high does the water get?', '2026-12-17', 'Hello,', '', 'In the flood of 2013 the creek stood 2.1 meters higher than today. Is the bridge above that?', '', 'Søren Kjær, Town of Juniper')],
    'Bridge from the side.dxf': ['2026-11-12', makeDxf({ model: walls([0, 20], [120, 20], [120, 24], [0, 24], [0, 20]) + [0, 20, 40, 60, 80, 100].map((x) => walls([x, 24], [x + 20, 40]) + walls([x, 40], [x + 20, 24])).join('') + walls([0, 40], [120, 40]) + shelf(-10, 6, 14, 14, 'Foundation') + shelf(116, 6, 14, 14, 'Foundation') + dxfText('Flood of 2013', 48, 14) })],
    'Railing post.stl': ['2026-10-09', boxStl('Railing post', { size: [6, 30, 60], at: [0, 0, 0] }, { size: [40, 30, 6], at: [6, 0, 0] }, { size: [6, 30, 20], at: [40, 0, 6] })],
    'Bolt cap.gcode': ['2026-10-08', cap(16, 60, '25m 10s', '8.20')],
    'Load test.xlsx': ['2026-12-08', makeExcel([{ name: 'Load', rows: [['Weight, kg', 'Bends, mm'], [500, 1.2], [1000, 2.5], [2000, 5.1], [4000, 10.4]] }])],
    'Permit bridge.pdf': ['2026-12-02', pdf('Permit for project P-1005', '', 'The Town of Juniper allows a footbridge', 'over Juniper Creek, if no fish are disturbed', 'between March and May.')],
    'Site diary.md': ['2026-12-11', '# Site diary\n\n| Day | What happened |\n| --- | --- |\n| December 9 | Measured the banks. The left one is 40 cm lower |\n| December 10 | Rain |\n| December 11 | More rain. A heron watched us |\n'],
    'Sensor data.json': ['2026-12-12', '{"project":"P-1005","sensor":"water level","unit":"cm","values":[84,86,91,107,132,128,115]}'],
    'Traffic notice.html': ['2026-10-13', page('The path by the creek is closed', '<p>From March, for <b>six weeks</b>. Please walk past the mill. It\'s prettier anyway.</p>')],
    'Survey in short.rtf': ['2026-09-12', rtf('The ground in short', 'Clay down to three meters, then rock.', 'The foundations stand on the rock.')],
  },

  'P-1006': {
    'رسالة من الجيران.txt': ['2026-12-10', lines('السلام عليكم،', '', 'شكرًا على الملعب الجديد. يلعب الأطفال هناك كل يوم بعد المدرسة.', 'هل يمكن وضع مقعد تحت الشجرة الكبيرة؟ الجدات يردن الجلوس في الظل.', '', 'مع أطيب التحيات،', 'ليلى حداد')],
    'Neighbors ask.eml': ['2026-12-17', email('Lena Fox <lena@example.com>', 'P-1006: what the neighbors ask', '2026-12-17', 'Hello,', '', 'Two neighbors asked about the noise, and one asked whether adults may use the slide.', '', 'I said yes to the slide.', 'Lena')],
    'Thank you.msg': ['2026-10-30', message('Søren Kjær', 'soren@example.com', 'P-1006: thank you!', '2026-10-30', '<p>The new swings are wonderful. My children are late for dinner every day.</p><p>Søren</p>')],
    'Broken swing.msg': ['2026-12-05', message('Søren Kjær', 'soren@example.com', 'P-1006: the chain of the swing', '2026-12-05', '<p>Hello,</p><p>The chain came loose after <b>one week</b>. Can it be repaired, or do we get a new one?</p><p>Søren</p>')],
    'Dice.3mf': ['2026-10-22', box3mf('Dice to sit on, small model', [16, 16, 16])],
    'Measuring stick.3mf': ['2026-10-22', box3mf('Measuring stick', [150, 25, 3])],
    'Button.gcode': ['2026-10-16', cap(12, 10, '3m 45s', '0.90')],
    'Survey answers.json': ['2026-11-02', '[{"question":"What should the playground have?","answers":{"a slide":61,"a tower":27,"a dragon":44}}]'],
    'Sand and wood.csv': ['2026-11-30', lines('Order,Date,What,How much,Total', '1021,2026-11-03,Sand,12 tons,540.00', '1022,2026-11-08,Larch posts,24,1296.00', '1023,2026-11-21,Rope,80 m,232.00')],
    'Playground costs.xlsx': ['2026-10-02', makeExcel([{ name: 'Costs', rows: [['What', 'Hours', 'Costs'], ['Tower', 64, 9800], ['Slide', 12, 6400], ['Two swings', 16, 3100], ['The dragon', 40, 5200]] }])],
    'Rules for the dragon.docx': ['2026-10-26', word('Rules for the dragon', 'Four children at a time may ride on it.', 'It doesn\'t bite, but its tail is slippery when it rains.')],
    'Invoice 1023.pdf': ['2026-11-21', pdf('Invoice 1023', '', 'To: Town of Juniper, for project P-1006', 'Date: November 21, 2026', '', '80 m x Rope     232.00', '', 'Total: 232.00')],
    'Safety check.ics': ['2026-12-01', event('P-1006: safety check of the playground', '20270112T090000Z', '20270112T103000Z', 'Meadow Park', 'Somebody has to try the slide.', 'Lena Fox')],
    'Lena Fox.vcf': ['2026-10-30', contact('Lena Fox', 'Architect. Runs P-1003 and P-1006', '+1 555 0101')],
    'To do playground.md': ['2026-09-29', '# What\'s left to do\n\n- [x] The swings\n- [x] The tower\n- [ ] Teach the dragon to stand still\n- [ ] Sand, **12 tons**\n'],
    'Poster text.rtf': ['2026-11-21', rtf('Come and play', 'Meadow Park opens on the first warm Saturday.', 'Bring cake.')],
  },

  // From before 2007, or from programs that still saved like that.
  'P-0412': Object.fromEntries(Object.entries({
    'Lease 2009.doc': '2009-08-20', 'Report water wheel.doc': '2008-12-03', 'Minutes site meeting 2010.doc': '2010-02-09', 'Letter about the roof.doc': '2011-05-16', 'Contract carpenter.doc': '2011-02-28',
    'Material list 2008.xls': '2008-06-30', 'Budget 2010.xls': '2010-01-04', 'Volunteers.xls': '2010-10-11', 'Old order form with a macro.xls': '2009-03-17', 'Cash box 2011.xls': '2011-12-24',
    'Before we start 2007.ppt': '2007-09-01', 'The mill for schools.ppt': '2009-04-22', 'How a water wheel works.ppt': '2010-11-02', 'Tour of the mill 2012.ppt': '2012-04-19', 'Funding plan 2007.ppt': '2007-01-15',
  }).map(([name, day]) => [name, [day, old(name)] as [string, Buffer]])),
};
