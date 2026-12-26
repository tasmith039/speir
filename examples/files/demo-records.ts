// Fills the index with made-up records of 3,000 made-up projects, to show how fast search is when there are millions.
// There are no files behind them. They're the same every time, and it stops at once if they're all there.
//
//     node demo-records.ts 3000000
import { pathToFileURL } from 'node:url';
import { ConnectionError, Speir } from '../../node/src/index.ts'; // In your own app: from '@sneakykiwi/speir'
import { formatOf } from './kinds.ts';
import { type Known, saveProjects } from './projects.ts';
import { FIELDS, INDEX, type Saved } from './record.ts';

const list = (s: string) => s.trim().split(/\s*,\s*/);
const FIRST = list(`Ada, Adam, Aisha, Alan, Alba, Amir, Amy, Anders, Andrea, Anil, Arthur, Astrid, Ben, Bianca, Boris, Bruno, Carla, Carlos, Cecilia, Chen, Chloe, Clara, Colin, Dana, Daniel, Dario, Diana, Dora, Edgar, Elena, Eli, Emil, Emma, Erik, Esther, Eva, Fatima, Felix, Fiona, Frank, Freya, Gabriel, George, Gina, Grace, Greta, Hana, Hans, Harry, Hector, Helen, Hugo, Ida, Igor, Ines, Irene, Isaac, Ivan, Jack, Jana, Jasper, Joan, Jonas, Julia, Karim, Karl, Kate, Kenji, Kim, Lars, Laura, Leah, Leo, Lena, Lin, Lucas, Lucy, Magnus, Marco, Maria, Martin, Maya, Mei, Milan, Mona, Nadia, Nathan, Nina, Noah, Nora, Olga, Oliver, Oscar, Paul, Petra, Philip, Priya, Rafael, Rania, Rosa, Ruben, Ruth, Samir, Sara, Sergio, Simon, Sofia, Stefan, Tara, Theo, Thomas, Tina, Tobias, Ursula, Vera, Victor, Walter, Wanda, Yara, Yusuf`);
const LAST = list(`Abbott, Adler, Ahmed, Almeida, Andersen, Baker, Banerjee, Barnes, Becker, Bell, Berg, Bianchi, Blake, Bishop, Brandt, Brooks, Burke, Campbell, Carter, Castro, Chan, Clark, Cohen, Costa, Cruz, Dahl, Davies, Diaz, Dixon, Doyle, Duarte, Eriksen, Evans, Farah, Ferrari, Fischer, Fleming, Flores, Foster, Fraser, Garcia, Gibson, Gomez, Graham, Grant, Gupta, Haas, Hansen, Harper, Hayes, Hoffman, Holm, Hughes, Ibrahim, Jacobs, Jansen, Jensen, Johansson, Kaur, Keller, Khan, Klein, Kowalski, Kumar, Lam, Lang, Larsen, Lindberg, Lopez, Lund, Maier, Marino, Marsh, Martin, Mason, Medina, Mehta, Meyer, Miller, Moreau, Morgan, Murphy, Nakamura, Nash, Nguyen, Nielsen, Olsen, Ortiz, Osman, Palmer, Park, Patel, Pereira, Perry, Petrov, Popov, Porter, Quinn, Ramos, Reid, Ricci, Rossi, Russo, Sanders, Santos, Sato, Schmidt, Schwarz, Shah, Silva, Singh, Stone, Suzuki, Svensson, Tanaka, Taylor, Torres, Turner, Vargas, Vogel, Wagner, Walsh, Weber, Wells, West, Winter, Wolf, Wong, Wright, Yamada, Young, Zhang, Ziegler`);
const PLACES = list(`Harbor, Maple, Northside, Riverside, Summit, Lakeview, Copper, Silver, Juniper, Orchard, Willow, Granite, Meadow, Lighthouse, Cedar, Falcon, Anchor, Prairie, Canyon, Birch, Coral, Ember, Fern, Glacier, Hazel, Island, Jasmine, Kestrel, Lantern, Marble, Nettle, Olive, Pebble, Quarry, Raven, Saffron, Timber, Union, Valley, Walnut`);
const BUILDINGS = list(`Library, School, Bakery, Hotel, Clinic, Station, Museum, Theater, Warehouse, Town Hall, Swimming Pool, Market Hall, Apartments, Office Tower, Fire Station, Sports Hall, Kindergarten, Hospital, Brewery, Cinema, Post Office, Greenhouse, Boathouse, Youth Center, Farm, Workshop, Chapel, Observatory`);
const JOBS = list(`new roof, extension, renovation, new kitchen, facade, entrance, elevator, heating, garden, parking garage, solar roof, new windows, staircase, lighting, foundations, courtyard, fire protection, attic, insulation, cellar`);
const TRADES = list(`Roofing, Electric, Plumbing, Glass, Steel, Concrete, Carpentry, Painting, Tiles, Elevators, Heating, Landscaping, Scaffolding, Surveyors, Architects, Engineers, Demolition, Insulation, Flooring, Locks, Cranes, Masonry, Windows, Lighting`);
const LOOKS = list(`Oak, Steel, Bamboo, Ceramic, Compact, Heavy, Quiet, Bright, Insulated, Galvanized, Adjustable, Vintage, Waterproof, Larch, Granite, Glass, Fireproof, Curved, Sliding, Stackable, Painted, Stainless, Concrete, Copper, Padded, Slim, Folding, Recycled, Frosted, Reinforced`);
const THINGS = list(`Door, Window, Skylight, Roof Tile, Beam, Handrail, Floorboard, Radiator, Light Switch, Ceiling Panel, Staircase, Gutter, Brick, Paving Stone, Cable Tray, Water Pump, Fire Door, Elevator Cabin, Sink, Wall Panel, Scaffold Board, Hinge, Fence Post, Bench, Lamp Post, Solar Panel, Heat Pump, Smoke Detector, Drain Pipe, Wall Tile, Shelf, Counter, Door Handle, Roof Truss, Facade Panel, Balcony, Awning, Bathtub, Cupboard, Partition, Chimney, Vent, Threshold, Column, Bracket, Anchor Bolt, Railing, Shutter, Gate, Canopy`);
const CITIES = list(`Lisbon, Oslo, Denver, Toronto, Leeds, Porto, Hamburg, Lyon, Krakow, Bergen, Austin, Seattle, Dublin, Ghent, Turin, Malmo, Bristol, Halifax, Graz, Valencia, Boston, Utrecht, Helsinki, Prague, Zagreb, Madison, Tucson, Basel, Nantes, Aarhus`);
const DAYS = list(`Monday, Tuesday, Wednesday, Thursday, Friday`);
const TEAMS = list(`the client, the architect, the electricians, accounting, purchasing, the workshop, the site manager, the night shift, the design team, the neighbors`);
const TOPICS = list(`the building permit, the new price list, the concrete, the scaffolding, the drawings, the safety rules, the fire inspection, warranty claims, the insurance, energy costs, the parking lot, working hours, the change order, the crane, the schedule, recycling, the color of the walls, the handover, the cables, the loading dock`);

/** Numbers that look random and are the same every time. */
function dice(seed: number) {
  let a = Math.imul(seed + 1, 0x9e3779b1);
  const next = () => { a = (a + 0x6d2b79f5) | 0; let t = Math.imul(a ^ (a >>> 15), a | 1); t ^= t + Math.imul(t ^ (t >>> 7), t | 61); return ((t ^ (t >>> 14)) >>> 0) / 2 ** 32; };
  const upTo = (n: number) => Math.floor(next() * n);
  return { next, upTo, of: <T>(all: readonly T[]) => all[upTo(all.length)]! };
}
type Dice = ReturnType<typeof dice>;

/** The people who write and get the mail. The first ones are in the most projects. */
const PEOPLE = Array.from({ length: 2000 }, (_, i) => {
  const d = dice(-2 - i);
  const [name, company] = [`${d.of(FIRST)} ${d.of(LAST)}`, `${d.of(PLACES)} ${d.of(TRADES)}`];
  return { name, company, email: `${name.toLowerCase().replace(' ', '.')}@${company.toLowerCase().replace(' ', '-')}.example` };
});
const somebody = (d: Dice) => PEOPLE[Math.floor(PEOPLE.length * d.next() ** 3)]!;

const DAY = 86_400_000;
const LAST_DAY = Date.UTC(2026, 8, 1); // The files of demo.ts are newer, so they come first.
/** How many projects there are. Their numbers start where nobody confuses them with those of demo.ts. */
const PROJECTS = 3000;
interface Made extends Known { team: typeof PEOPLE; start: number; end: number }
export const projects: Made[] = Array.from({ length: PROJECTS }, (_, i) => {
  const d = dice(-10_000 - i);
  const [place, building] = [d.of(PLACES), d.of(BUILDINGS)];
  const start = Date.UTC(2006, 0, 9) + d.upTo((Date.UTC(2026, 3, 1) - Date.UTC(2006, 0, 9)) / DAY) * DAY;
  const end = start + (120 + d.upTo(700)) * DAY;
  const team = [...new Set(Array.from({ length: 5 + d.upTo(6) }, () => somebody(d)))];
  return {
    id: `P-${2001 + i}`, name: `${place} ${building} ${d.of(JOBS)}`, client: d.upTo(3) ? `${place} ${building}` : `City of ${place}`, city: d.of(CITIES),
    lead: team[0]!.name, status: end > LAST_DAY ? 'Under way' : 'Finished', team, start, end: Math.min(end, LAST_DAY),
  };
});

interface About { project: Made; thing: string; company: string; number: number }
const SENTENCES: ((d: Dice, about: About) => string)[] = [
  (d, { thing }) => `We need ${2 + d.upTo(60)} more of the ${thing}, if you still have them.`,
  (d, { project }) => `The delivery for ${project.name} arrives on ${d.of(DAYS)} before ${8 + d.upTo(9)} o'clock.`,
  (d, { thing }) => `The ${thing} came damaged, and the box was open. ${d.of(['Please send new ones.', 'Can we get our money back?', 'I have added pictures.'])}`,
  (d) => `Please tell ${d.of(TEAMS)} about ${d.of(TOPICS)} before the end of the week.`,
  (d) => `The meeting about ${d.of(TOPICS)} moves to ${d.of(DAYS)}, at the site.`,
  (_d, { project, number }) => `Invoice ${number} for ${project.id} is still open. The payment was due two weeks ago.`,
  (d, { thing }) => `The ${thing} is ${d.of(['sold out until spring', 'back in stock', 'cheaper from next month', 'two centimeters too long', 'tested and approved'])}.`,
  (d, { project }) => `${d.of(project.team).name} takes care of ${d.of(TOPICS)} while I'm on vacation.`,
  (d) => `Costs for ${d.of(TOPICS)} went ${d.of(['up', 'down'])} by ${1 + d.upTo(30)} percent compared with the plan.`,
  (d, { project }) => `The client in ${project.city} asks for a decision on ${d.of(TOPICS)}.`,
  (d) => `${d.of(['Rain', 'Wind', 'Frost', 'A broken truck', 'A missing key'])} cost us ${1 + d.upTo(9)} days, so everything after that moves too.`,
  (d) => `Nobody has answered the question about ${d.of(TOPICS)} yet. Who knows more?`,
];

/** How many of a hundred have each ending. Until 2010, people still used .doc, .xls and .ppt. */
const ENDINGS = Object.entries({ eml: 26, msg: 16, pdf: 20, docx: 15, xlsx: 12, csv: 4, pptx: 3, md: 1, ics: 2, vcf: 1 }).flatMap(([ending, n]) => Array<string>(n).fill(ending));
const OLDER: Record<string, string> = { docx: 'doc', xlsx: 'xls', pptx: 'ppt', md: 'txt' };

/** Record number `i`, for as many as you want. */
export function record(i: number): Saved {
  const d = dice(i);
  const project = projects[Math.floor(PROJECTS * d.next() ** 1.5)]!; // Some are larger than others.
  const date = new Date(project.start + Math.floor(d.next() * (project.end - project.start) / 60_000) * 60_000).toISOString();
  const any = d.of(ENDINGS);
  const ending = date < '2010' ? OLDER[any] ?? any : any;
  const [who, other] = [d.of(project.team), d.of(project.team)];
  const { company } = who;
  const from = { name: who.name, email: who.email };
  const thing = `${d.of(LOOKS)} ${d.of(THINGS)}`;
  const number = 100_000 + i;
  const left = [...SENTENCES]; // Nothing is said twice.
  const says = (n: number) => Array.from({ length: n }, () => left.splice(d.upTo(left.length), 1)[0]!(d, { project, thing, company, number })).join(' ');
  const topic = d.of(TOPICS).replace(/^the /, '');
  const row = () => [`${d.of(LOOKS)} ${d.of(THINGS)}`, 1 + d.upTo(90), (3 + d.next() * 240).toFixed(2)];
  const heading = `${project.id} ${project.name}`;
  let file: string, text: string;
  let more: Partial<Saved> = {};
  switch (ending) {
    case 'eml': case 'msg': {
      const to = { name: other.name, email: other.email };
      const title = `${project.id}: ${d.of([`order ${number}`, `${thing}`, `question about the ${thing}`, `invoice ${number}`, topic, `delivery on ${d.of(DAYS)}`])}`;
      file = `${title.replace(':', '')}.${ending}`;
      text = `Hello ${to.name.split(' ')[0]},\n\n${says(2 + d.upTo(3))}\n\n${says(1)}\n\n${d.of(['Thank you', 'Best regards', 'See you at the site'])},\n${from.name}\n${company}`;
      more = { title, from, to: [to], people: [...new Set([from.email, to.email])], ...(d.upTo(5) === 0 && { attachments: [{ name: d.of([`Invoice ${number}.pdf`, `Drawing ${number}.dwg`, `Picture ${number}.jpg`]), size: 20_000 + d.upTo(200_000) }] }) };
      break;
    }
    case 'pdf': case 'xlsx': case 'xls': case 'csv': {
      const what = d.of(ending === 'pdf' ? ['Invoice', 'Permit', 'Delivery note', 'Offer'] : ['Order', 'Price list', 'Material list', 'Costs']);
      const rows = Array.from({ length: 3 + d.upTo(5) }, row);
      file = `${what} ${number} ${company}.${ending}`;
      text = ending === 'pdf' ? `${what} ${number}\n${heading}\n\nFrom: ${company}\nTo: ${project.client}, ${project.city}\n\n${rows.map(([p, n, price]) => `${n} x ${p}   ${price}`).join('\n')}\n\n${says(1)}` : ['Material,How many,Price', ...rows.map((r) => r.join(','))].join('\n');
      break;
    }
    case 'ics': {
      const title = `${project.id}: meeting about ${topic}`;
      [file, text, more] = [`${title.replace(':', '')}.ics`, `${title}\n${project.name}, ${project.city}\n\nWith ${who.name}, ${company}\n\n${says(1)}`, { title, people: [who.email] }];
      break;
    }
    case 'vcf': {
      [file, text, more] = [`${who.name}.vcf`, `${who.name}\n${company}\n${who.email}\n\nWorks on ${heading}\n\n${says(1)}`, { title: who.name, people: [who.email] }];
      break;
    }
    default: {
      const title = `${d.of(['Report on', 'Notes on', 'Plan for', 'Summary of', 'Minutes about'])} ${topic}`;
      [file, text, more] = [`${title} ${number}.${ending}`, `${title}\n${heading}\n\n${says(2)}\n\n${says(2 + d.upTo(2))}`, { title }];
    }
  }
  return { file, project: project.id, name: file.replace(/[^\p{L}\p{N}]+/gu, ' ').trim(), ending, kind: formatOf(file)!.kind, show: 'page', text, date, size: Math.round(2_000 * 1.0008 ** d.upTo(9000)), made: true, ...more };
}
export const idOf = (i: number) => i.toString(16).padStart(32, '0');

if (import.meta.url === pathToFileURL(process.argv[1] ?? '').href) {
  const many = Number(process.argv[2]);
  if (!Number.isInteger(many) || many < 0) throw new Error('Say how many: node demo-records.ts 3000000');
  const speir = new Speir(process.env.SPEIR_URL, { password: process.env.SPEIR_PASSWORD, timeout: 3_600_000 });
  await speir.ready();
  const files = speir.index<Saved>(INDEX, FIELDS);
  // The last one is saved last, so when it's there, and from this version, all of them are.
  if (many && (await files.get(idOf(many - 1)))?.text !== record(many - 1).text) {
    await saveProjects(speir, projects.map(({ team, start, end, ...project }) => project));
    const started = Date.now();
    const seconds = () => (Date.now() - started) / 1000;
    let at = 0;
    const everything = function* () {
      for (; at < many; at++) {
        if (at && at % 250_000 === 0) console.log(`${at.toLocaleString('en')} records in ${seconds().toFixed(0)} seconds`);
        yield record(at);
      }
    };
    await files.putMany(everything(), { id: () => idOf(at), batch: 5000, refresh: true });
    console.log(`Saved ${many.toLocaleString('en')} records in ${seconds().toFixed(0)} seconds`);
    // They're in many pieces now, and every search looks through all of them. As one piece, that's a lot faster.
    // On a slow disk that takes longer than the 5 minutes that Node.js waits for an answer. Speir finishes it anyway.
    const merged = await speir.request('POST', `/${INDEX}/_forcemerge?max_num_segments=1`).then(() => true, (e) => { if (e instanceof ConnectionError) return false; throw e; });
    console.log(merged ? `Merged them, ${seconds().toFixed(0)} seconds in all` : 'Still merging them');
  } else console.log(`All ${many.toLocaleString('en')} records are there`);
}
