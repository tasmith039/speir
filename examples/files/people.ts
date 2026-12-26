// Lets a demo show the files as different people see them. Each gets a key for their own projects, which is what an app
// with a login does once it has checked somebody's token. There's no login here: whoever opens the page picks who to be.
import { readFile } from 'node:fs/promises';
import { Speir } from '../../node/src/index.ts'; // In your own app: from '@sneakykiwi/speir'
import { isProject } from './projects.ts';
import { INDEX } from './record.ts';

export interface Person {
  name: string;
  /** Who they are, in a few words. */
  about?: string;
  /** The ids of the projects they may see. */
  projects: string[];
}

/** From a JSON file such as `{"peter": {"name": "Peter Hall", "projects": ["P-1003"]}}`. */
export async function readPeople(file: string): Promise<Map<string, Person>> {
  const people = new Map<string, Person>(Object.entries(JSON.parse(await readFile(file, 'utf8'))));
  for (const [id, { name, projects }] of people) {
    if (!/^[a-z0-9-]{1,50}$/.test(id)) throw new Error(`"${id}" can't be the id of a person. It takes small letters, numbers and dashes`);
    if (typeof name !== 'string' || !Array.isArray(projects) || !projects.every((p) => typeof p === 'string' && isProject(p))) throw new Error(`"${id}" needs a name, and a list of projects`);
  }
  return people;
}

/** What to ask Speir for: a key that reads the files of these projects, and what those projects are called. */
export function keyFor(projects: string[]) {
  // Somebody without projects sees nothing. A key without a query would see everything.
  const only = (query: object) => (projects.length ? query : { match_none: {} });
  const read = (index: string, query: object) => ({ names: [index], privileges: ['read', 'view_index_metadata'], query: only(query) });
  return {
    name: `Projects: ${projects.join(', ') || 'none'}`.slice(0, 200),
    expiration: '15m',
    role_descriptors: { reader: { indices: [read(INDEX, { terms: { project: projects } }), read(`${INDEX}-projects`, { ids: { values: projects } })] } },
  };
}

/** Shorter than the key lasts, so that nobody starts something with a key that's about to end. */
const KEPT = 10 * 60_000;

/** Opens Speir for people. Those with the same projects share a key, and it's used again: every new one is a write to disk. */
export class Keys {
  readonly #kept = new Map<string, { opened: Promise<Speir>; until: number }>();
  readonly #speir: Speir;
  readonly #address: string | undefined;
  /** `speir` is opened with the password, as only that can make keys. */
  constructor(speir: Speir, address: string | undefined) { [this.#speir, this.#address] = [speir, address]; }

  for(projects: string[]): Promise<Speir> {
    const own = [...new Set(projects)].sort();
    const which = JSON.stringify(own);
    const now = Date.now();
    for (const [key, { until }] of this.#kept) if (until <= now) this.#kept.delete(key);
    const before = this.#kept.get(which);
    if (before) return before.opened;
    const opened = this.#speir.request<{ encoded: string }>('POST', '/_security/api_key', keyFor(own)).then(({ encoded }) => new Speir(this.#address, { apiKey: encoded }));
    this.#kept.set(which, { opened, until: now + KEPT });
    opened.catch(() => this.#kept.delete(which)); // The next one tries again.
    return opened;
  }
}
