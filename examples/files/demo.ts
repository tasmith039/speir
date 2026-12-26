// Makes the files of a small building company, sorted by project, to show this example with. They're the same every time,
// so saving them again changes nothing.
//
//     node demo.ts /tmp/projects && READ_ONLY=1 node app.ts /tmp/projects
//     node demo.ts /tmp/projects --fresh      also removes the files that Speir has from an older demo
import { mkdir, utimes, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { Speir } from '../../node/src/index.ts'; // In your own app: from '@sneakykiwi/speir'
import { FILES, PASSWORDS, PEOPLE, PROJECTS } from './demo-files.ts';
import { thread } from './demo-thread.ts';
import { lines, pdf } from './demo-tools.ts';
import { FIELDS, INDEX, type Saved } from './record.ts';

const lighthouse = FILES['P-1004']!;
lighthouse['RE P-1004 the lens cap is cracked.eml'] = ['2026-12-23', await thread([
  { name: 'Invoice 1047.pdf', type: 'application/pdf', data: pdf('Invoice 1047', '', 'To: Friends of the Lighthouse, for project P-1004', 'Date: December 23, 2026', '', '1 x Lens cap, printed, orange     0.00', '', 'Total: 0.00', '', 'Replaces a part that came broken.') },
  { name: 'Lens cap 68 mm.gcode', type: 'text/x-gcode', data: lighthouse['Lens cap.gcode']![1] },
  { name: 'Packing list −5 °C.csv', type: 'text/csv; charset=utf-8', data: lines('Item,How many,Why', 'Lens cap,1,The orange one', 'Spare batteries,4,Cold empties them. Keep them in a pocket', 'Thin gloves,1,To turn the screws', 'Star map,1,It works without a phone', 'Hot chocolate,2,') },
])];

const [folder, fresh] = process.argv.slice(2);
if (!folder) throw new Error('Say where to put the files: node demo.ts folder');
if (fresh === '--fresh') {
  const speir = new Speir(process.env.SPEIR_URL, { password: process.env.SPEIR_PASSWORD });
  await speir.ready();
  await speir.index<Saved>(INDEX, FIELDS).deleteWhere({ made: { not: true } }, { refresh: true }); // Not the records of demo-records.ts.
}
for (const [project, files] of Object.entries(FILES)) {
  await mkdir(join(folder, project), { recursive: true });
  for (const [name, [day, data]] of Object.entries(files)) {
    const [path, date] = [join(folder, project, name), new Date(`${day}T10:00:00Z`)];
    await writeFile(path, data);
    await utimes(path, date, date);
  }
}
// For the app. It leaves out files whose name starts with a dot, and reads what the projects are called in this one.
await writeFile(join(folder, '.projects.json'), JSON.stringify(PROJECTS));
// With DEMO_PASSWORDS.
await writeFile(join(folder, '.passwords.json'), JSON.stringify(PASSWORDS));
// With VIEW_AS.
await writeFile(join(folder, '.people.json'), JSON.stringify(PEOPLE));
console.log(`Made ${Object.values(FILES).flatMap(Object.keys).length} files of ${Object.keys(FILES).length} projects in ${folder}`);
