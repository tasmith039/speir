// Fills the index with made-up records, to show how fast search is when there are millions. There are no files behind
// them. They're the same every time, and it stops at once if they're all there.
//
//     node demo-records.ts 3000000
import { pathToFileURL } from 'node:url';
import { ConnectionError, Speir } from '../../node/src/index.ts'; // In your own app: from '@sneakykiwi/speir'
import { formatOf } from './kinds.ts';
import { FIELDS, INDEX, type Saved } from './record.ts';

const list = (s: string) => s.trim().split(/\s*,\s*/);
const FIRST = list(`Ada, Adam, Aisha, Alan, Alba, Amir, Amy, Anders, Andrea, Anil, Arthur, Astrid, Ben, Bianca, Boris, Bruno, Carla, Carlos, Cecilia, Chen, Chloe, Clara, Colin, Dana, Daniel, Dario, Diana, Dora, Edgar, Elena, Eli, Emil, Emma, Erik, Esther, Eva, Fatima, Felix, Fiona, Frank, Freya, Gabriel, George, Gina, Grace, Greta, Hana, Hans, Harry, Hector, Helen, Hugo, Ida, Igor, Ines, Irene, Isaac, Ivan, Jack, Jana, Jasper, Joan, Jonas, Julia, Karim, Karl, Kate, Kenji, Kim, Lars, Laura, Leah, Leo, Lena, Lin, Lucas, Lucy, Magnus, Marco, Maria, Martin, Maya, Mei, Milan, Mona, Nadia, Nathan, Nina, Noah, Nora, Olga, Oliver, Oscar, Paul, Petra, Philip, Priya, Rafael, Rania, Rosa, Ruben, Ruth, Samir, Sara, Sergio, Simon, Sofia, Stefan, Tara, Theo, Thomas, Tina, Tobias, Ursula, Vera, Victor, Walter, Wanda, Yara, Yusuf`);
const LAST = list(`Abbott, Adler, Ahmed, Almeida, Andersen, Baker, Banerjee, Barnes, Becker, Bell, Berg, Bianchi, Blake, Bishop, Brandt, Brooks, Burke, Campbell, Carter, Castro, Chan, Clark, Cohen, Costa, Cruz, Dahl, Davies, Diaz, Dixon, Doyle, Duarte, Eriksen, Evans, Farah, Ferrari, Fischer, Fleming, Flores, Foster, Fraser, Garcia, Gibson, Gomez, Graham, Grant, Gupta, Haas, Hansen, Harper, Hayes, Hoffman, Holm, Hughes, Ibrahim, Jacobs, Jansen, Jensen, Johansson, Kaur, Keller, Khan, Klein, Kowalski, Kumar, Lam, Lang, Larsen, Lindberg, Lopez, Lund, Maier, Marino, Marsh, Martin, Mason, Medina, Mehta, Meyer, Miller, Moreau, Morgan, Murphy, Nakamura, Nash, Nguyen, Nielsen, Olsen, Ortiz, Osman, Palmer, Park, Patel, Pereira, Perry, Petrov, Popov, Porter, Quinn, Ramos, Reid, Ricci, Rossi, Russo, Sanders, Santos, Sato, Schmidt, Schwarz, Shah, Silva, Singh, Stone, Suzuki, Svensson, Tanaka, Taylor, Torres, Turner, Vargas, Vogel, Wagner, Walsh, Weber, Wells, West, Winter, Wolf, Wong, Wright, Yamada, Young, Zhang, Ziegler`);
const PLACES = list(`Harbor, Maple, Northside, Riverside, Summit, Lakeview, Copper, Silver, Juniper, Orchard, Willow, Granite, Meadow, Lighthouse, Cedar, Falcon, Anchor, Prairie, Canyon, Birch, Coral, Ember, Fern, Glacier, Hazel, Island, Jasmine, Kestrel, Lantern, Marble, Nettle, Olive, Pebble, Quarry, Raven, Saffron, Timber, Union, Valley, Walnut`);
const TRADES = list(`Coffee, Bakery, Books, Dental, Design, Electric, Flowers, Garage, Gardens, Hardware, Hotel, Interiors, Kitchens, Laundry, Logistics, Music, Optics, Outdoors, Pharmacy, Photo, Plumbing, Print, Records, Roofing, School, Sports, Studio, Tailors, Tools, Toys, Travel, Veterinary`);
const LOOKS = list(`Wireless, Folding, Steel, Bamboo, Ceramic, Portable, Compact, Heavy, Quiet, Bright, Insulated, Magnetic, Adjustable, Solar, Vintage, Waterproof, Leather, Cotton, Oak, Glass, Digital, Rechargeable, Cordless, Stackable, Ergonomic, Stainless, Woollen, Copper, Padded, Slim`);
const THINGS = list(`Keyboard, Desk Lamp, Chef Knife, Water Bottle, Backpack, Office Chair, Headphones, Tripod, Telescope, Notebook, Kettle, Toaster, Drill, Screwdriver Set, Tent, Sleeping Bag, Bicycle Pump, Speaker, Microphone, Monitor Stand, Bookshelf, Storage Box, Picture Frame, Wall Clock, Blanket, Umbrella, Suitcase, Thermometer, Scale, Mixer, Frying Pan, Cutting Board, Lunch Box, Coffee Grinder, Watering Can, Garden Hose, Bird Feeder, Chess Set, Puzzle, Guitar Stand, Camera Bag, Binoculars, Compass, First Aid Kit, Extension Cord, Router, Printer, Label Maker, Stapler, Whiteboard`);
const CITIES = list(`Lisbon, Oslo, Denver, Toronto, Leeds, Porto, Hamburg, Lyon, Krakow, Bergen, Austin, Seattle, Dublin, Ghent, Turin, Malmo, Bristol, Halifax, Graz, Valencia, Boston, Utrecht, Helsinki, Prague, Zagreb, Madison, Tucson, Basel, Nantes, Aarhus`);
const DAYS = list(`Monday, Tuesday, Wednesday, Thursday, Friday`);
const TEAMS = list(`sales, support, the warehouse, accounting, purchasing, the workshop, marketing, the night shift, the design team, management`);
const TOPICS = list(`delivery times, the new price list, returns, packaging, the website, staff training, the summer sale, warranty claims, the insurance, energy costs, the parking lot, opening hours, the annual inventory, safety rules, the software update, recycling, the lease, the trade fair, customer reviews, the loading dock`);

/** Numbers that look random and are the same every time. */
function dice(seed: number) {
  let a = Math.imul(seed + 1, 0x9e3779b1);
  const next = () => { a = (a + 0x6d2b79f5) | 0; let t = Math.imul(a ^ (a >>> 15), a | 1); t ^= t + Math.imul(t ^ (t >>> 7), t | 61); return ((t ^ (t >>> 14)) >>> 0) / 2 ** 32; };
  const upTo = (n: number) => Math.floor(next() * n);
  return { next, upTo, of: <T>(all: readonly T[]) => all[upTo(all.length)]! };
}
type Dice = ReturnType<typeof dice>;

/** The people who write and get the mail. The first ones do it most. */
const PEOPLE = Array.from({ length: 2000 }, (_, i) => {
  const d = dice(-2 - i);
  const [name, company] = [`${d.of(FIRST)} ${d.of(LAST)}`, `${d.of(PLACES)} ${d.of(TRADES)}`];
  return { name, company, email: `${name.toLowerCase().replace(' ', '.')}@${company.toLowerCase().replace(' ', '-')}.example` };
});
const somebody = (d: Dice) => PEOPLE[Math.floor(PEOPLE.length * d.next() ** 3)]!;
const SENTENCES: ((d: Dice, product: string, company: string, number: number) => string)[] = [
  (d, p) => `We'd like to order ${2 + d.upTo(60)} of the ${p}, if you still have them.`,
  (d, _p, c) => `The delivery for ${c} arrives on ${d.of(DAYS)} before ${8 + d.upTo(9)} o'clock.`,
  (d, p) => `Two of the ${p} came damaged, and the box was open. ${d.of(['Please send new ones.', 'Can we get our money back?', 'I have added pictures.'])}`,
  (d) => `Please tell ${d.of(TEAMS)} about ${d.of(TOPICS)} before the end of the week.`,
  (d) => `The meeting about ${d.of(TOPICS)} moves to ${d.of(DAYS)}, in ${d.of(CITIES)}.`,
  (_d, _p, c, n) => `Invoice ${n} for ${c} is still open. The payment was due two weeks ago.`,
  (d, p) => `The ${p} is ${d.of(['sold out until spring', 'back in stock', 'cheaper from next month', 'only available in blue', 'tested and approved'])}.`,
  (d) => `${d.of(FIRST)} from ${d.of(TEAMS)} takes care of ${d.of(TOPICS)} while I'm on vacation.`,
  (d) => `Costs for ${d.of(TOPICS)} went ${d.of(['up', 'down'])} by ${1 + d.upTo(30)} percent compared with last year.`,
  (d) => `Our branch in ${d.of(CITIES)} asks for a decision on ${d.of(TOPICS)}.`,
  (_d, _p, _c, n) => `The tracking number is ${n}-${(n * 7) % 9973}. It has been handed to the carrier.`,
  (d) => `Nobody has answered the question about ${d.of(TOPICS)} yet. Who knows more?`,
];

/** How many of a hundred have each ending. */
const ENDINGS = Object.entries({ eml: 25, msg: 15, pdf: 19, docx: 11, xlsx: 9, csv: 4, pptx: 3, doc: 4, xls: 3, ppt: 1, md: 2, txt: 1, ics: 2, vcf: 1 }).flatMap(([ending, n]) => Array<string>(n).fill(ending));
const NEW = [Date.UTC(2012, 0, 2), Date.UTC(2026, 8, 1)] as const;
const OLD = [Date.UTC(2005, 0, 3), Date.UTC(2014, 5, 1)] as const; // When people still used .doc, .xls and .ppt.

/** Record number `i`, for as many as you want. */
export function record(i: number): Saved {
  const d = dice(i);
  const ending = d.of(ENDINGS);
  const [who, other] = [somebody(d), somebody(d)];
  const { company } = who;
  const from = { name: who.name, email: who.email };
  const product = `${d.of(LOOKS)} ${d.of(THINGS)}`;
  const number = 100_000 + i;
  const [start, end] = ['doc', 'xls', 'ppt'].includes(ending) ? OLD : NEW;
  const date = new Date(start + Math.floor(d.next() * (end - start) / 60_000) * 60_000).toISOString();
  const left = [...SENTENCES]; // Nothing is said twice.
  const says = (n: number) => Array.from({ length: n }, () => left.splice(d.upTo(left.length), 1)[0]!(d, product, company, number)).join(' ');
  const about = d.of(TOPICS).replace(/^the /, '');
  const row = () => [`${d.of(LOOKS)} ${d.of(THINGS)}`, 1 + d.upTo(90), (3 + d.next() * 240).toFixed(2)];
  let file: string, text: string;
  let more: Partial<Saved> = {};
  switch (ending) {
    case 'eml': case 'msg': {
      const to = { name: other.name, email: other.email };
      const title = d.of([`Order ${number}`, `RE: ${product}`, `Question about the ${product}`, `Invoice ${number}`, `RE: ${about}`, `Delivery to ${d.of(CITIES)}`]);
      file = `${title.replace(':', '')}.${ending}`;
      text = `Hello ${to.name.split(' ')[0]},\n\n${says(2 + d.upTo(3))}\n\n${says(1)}\n\n${d.of(['Thank you', 'Best regards', 'See you soon'])},\n${from.name}\n${company}`;
      more = { title, from, to: [to], people: [...new Set([from.email, to.email])], ...(d.upTo(5) === 0 && { attachments: [{ name: `Invoice ${number}.pdf`, size: 20_000 + d.upTo(200_000) }] }) };
      break;
    }
    case 'pdf': case 'xlsx': case 'xls': case 'csv': {
      const what = d.of(ending === 'pdf' ? ['Invoice', 'Receipt', 'Delivery note', 'Quote'] : ['Order', 'Price list', 'Stock count', 'Sales']);
      const rows = Array.from({ length: 3 + d.upTo(5) }, row);
      file = `${what} ${number} ${company}.${ending}`;
      text = ending === 'pdf' ? `${what} ${number}\n\nTo: ${company}, ${d.of(CITIES)}\n\n${rows.map(([p, n, price]) => `${n} x ${p}   ${price}`).join('\n')}\n\n${says(1)}` : ['Product,How many,Price', ...rows.map((r) => r.join(','))].join('\n');
      break;
    }
    case 'ics': {
      const title = `Meeting about ${about}`;
      [file, text, more] = [`${title}.ics`, `${title}\n${d.of(CITIES)}\n\nWith ${who.name}, ${company}\n\n${says(1)}`, { title, people: [who.email] }];
      break;
    }
    case 'vcf': {
      [file, text, more] = [`${who.name}.vcf`, `${who.name}\n${company}\n${who.email}\n${d.of(CITIES)}\n\n${says(1)}`, { title: who.name, people: [who.email] }];
      break;
    }
    default: {
      const title = `${d.of(['Report on', 'Notes on', 'Plan for', 'Summary of', 'Guide to'])} ${about}`;
      [file, text, more] = [`${title} ${number}.${ending}`, `${title}\n\n${says(2)}\n\n${says(2 + d.upTo(2))}`, { title }];
    }
  }
  return { file, name: file.replace(/[^\p{L}\p{N}]+/gu, ' ').trim(), ending, kind: formatOf(file)!.kind, show: 'page', text, date, size: Math.round(2_000 * 1.0008 ** d.upTo(9000)), made: true, ...more };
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
