// What people can change about the search, and the versions that were saved. The page for it is in settings.js.
import { createHash, timingSafeEqual } from 'node:crypto';
import { ConflictError, type Speir, SpeirError } from '../../node/src/index.ts';
import { INDEX } from './record.ts';

/** Where words are looked for, and the fields that are. The sender's address counts half as much as the name. */
export const PLACES = { title: ['title'], name: ['name'], file: ['file'], from: ['from.name', 'from.email'], to: ['to.name'], attachments: ['attachments.name'], text: ['text'] } as const;
export type Place = keyof typeof PLACES;
export const FACETS = ['project', 'type', 'language', 'has', 'year', 'size', 'person'] as const;
export type FacetName = typeof FACETS[number];

export interface Settings {
  /** From 0 to 10. Words aren't looked for where it's 0. */
  weights: Record<Place, number>;
  /** Whether newer files come before older ones that fit as well. */
  newer: 'off' | 'little' | 'lot';
  /** Forgive misspelt words. */
  typos: boolean;
  /** Whether a file needs all the words, or any of them. */
  match: 'all' | 'any';
  /** The ones next to the results, in this order, each with how many values it shows before "more". */
  facets: { name: FacetName; values: number }[];
  /** Words and phrases that mean the same. Whoever types one of them finds the others too. */
  synonyms: string[][];
}

export const DEFAULTS: Settings = {
  weights: { title: 3, name: 3, file: 3, from: 2, to: 1, attachments: 1, text: 1 },
  newer: 'off', typos: true, match: 'all',
  facets: FACETS.map((name) => ({ name, values: 6 })),
  synonyms: [],
};

/** Something is wrong with what somebody sent, and this says what. */
export class Wrong extends Error {}

const object = (value: unknown, what: string, keys: readonly string[]): Record<string, unknown> => {
  if (typeof value !== 'object' || value === null || Array.isArray(value)) throw new Wrong(`${what} must be an object`);
  const other = Object.keys(value).find((key) => !keys.includes(key));
  if (other !== undefined) throw new Wrong(`${what} can't have "${other.slice(0, 50)}"`);
  const missing = keys.find((key) => !Object.hasOwn(value, key));
  if (missing) throw new Wrong(`${what} must have "${missing}"`);
  return value as Record<string, unknown>;
};
const list = (value: unknown, what: string, most: number): unknown[] => {
  if (!Array.isArray(value)) throw new Wrong(`${what} must be a list`);
  if (value.length > most) throw new Wrong(`There can be ${most} ${what}, not ${value.length}`);
  return value;
};
const oneOf = <const T>(value: unknown, what: string, all: readonly T[]): T => {
  if (!all.includes(value as T)) throw new Wrong(`${what} must be one of ${all.join(', ')}`);
  return value as T;
};

/** Anybody can send settings to try them, so nothing gets through that isn't known. */
export function checked(value: unknown): Settings {
  const all = object(value, 'The settings', Object.keys(DEFAULTS));
  const given = object(all.weights, 'The weights', Object.keys(PLACES));
  const weights = Object.fromEntries(Object.entries(given).map(([place, weight]) => {
    if (typeof weight !== 'number' || !(weight >= 0 && weight <= 10)) throw new Wrong('A weight must be a number from 0 to 10');
    return [place, weight];
  })) as Settings['weights'];
  if (!Object.values(weights).some(Boolean)) throw new Wrong('At least one weight must be more than 0, or nothing can be found');

  const facets = list(all.facets, 'facets', FACETS.length).map((facet) => {
    const { name, values } = object(facet, 'A facet', ['name', 'values']);
    if (!Number.isInteger(values) || (values as number) < 1 || (values as number) > 20) throw new Wrong('A facet can show 1 to 20 values');
    return { name: oneOf(name, 'A facet', FACETS), values: values as number };
  });
  if (new Set(facets.map((f) => f.name)).size < facets.length) throw new Wrong('Each facet can only be there once');

  const synonyms = list(all.synonyms, 'lines of synonyms', 200).map((line) => {
    const words = [...new Set(list(line, 'words on a line', 10).map((word) => {
      if (typeof word !== 'string') throw new Wrong('A synonym must be text');
      const plain = word.trim().toLowerCase().replace(/\s+/g, ' ');
      if (!/[\p{L}\p{N}]/u.test(plain)) throw new Wrong('A synonym needs a letter or a number');
      if (plain.length > 60 || plain.split(' ').length > 5) throw new Wrong(`"${plain.slice(0, 60)}" is too long for a synonym`);
      return plain;
    }))];
    if (words.length < 2) throw new Wrong(`A line of synonyms needs at least two different words${words[0] ? `, and "${words[0]}" is alone` : ''}`);
    return words;
  });
  if (typeof all.typos !== 'boolean') throw new Wrong('typos must be true or false');
  return { weights, newer: oneOf(all.newer, 'newer', ['off', 'little', 'lot']), typos: all.typos, match: oneOf(all.match, 'match', ['all', 'any']), facets, synonyms };
}

export interface Version { version: number; at: string; settings: Settings }
/** With the one that's used now. */
const KEPT = 11;
const hash = (text: string) => createHash('sha256').update(text).digest();

/**
 * The settings that everybody gets. Each time somebody saves them that's a new version, in a small index of their own.
 * Every copy of the app reads them when it starts, so with more than one, start the others again after a change.
 */
export class Saved {
  versions: Version[] = []; // The newest first.
  version = 0; // The newest one, also when it can't be used.
  readonly #index;
  readonly #password: Buffer | undefined;
  #wrong: number[] = []; // When somebody typed a wrong password.
  #readable = false;

  constructor(speir: Speir, password: string | undefined) {
    if (password && password.length < 8) throw new Error('SETTINGS_PASSWORD must have at least 8 characters');
    this.#password = password ? hash(password) : undefined;
    // The settings are kept as text, which isn't searched.
    this.#index = speir.index<{ version: number; at: string; settings: string }>(`${INDEX}-settings`, { version: 'long', at: 'date' });
  }

  get now(): Settings { return this.versions[0]?.settings ?? DEFAULTS; }
  get canSave(): boolean { return !!this.#password && this.#readable; }

  async read(): Promise<void> {
    try {
      const { records } = await this.#index.search({ sort: '-version', size: KEPT });
      // One that an earlier version of the app saved may miss something, or have too much.
      this.versions = records.flatMap(({ version, at, settings }) => { try { return [{ version, at, settings: checked(JSON.parse(settings)) }]; } catch (e: any) { console.log(`Version ${version} of the settings isn't used: ${e.message}`); return []; } });
      this.version = records[0]?.version ?? 0;
      this.#readable = true;
    } catch (e) {
      // With a key that only sees the files, these are the normal ones.
      if (!(e instanceof SpeirError && [401, 403].includes(e.status))) throw e;
    }
  }

  /** `from` is the version that somebody started with, so that nobody undoes what somebody else just saved. */
  async save(password: unknown, settings: Settings, from: unknown): Promise<void> {
    if (!this.#password || !this.#readable) throw new Wrong('Settings can\'t be saved here');
    const now = Date.now();
    this.#wrong = this.#wrong.filter((t) => t > now - 60_000);
    if (this.#wrong.length >= 10) throw new Wrong('There were too many wrong passwords. Try again in a minute');
    if (typeof password !== 'string' || !timingSafeEqual(hash(password), this.#password)) { this.#wrong.push(now); throw new Wrong('That isn\'t the password'); }
    const other = 'Somebody else saved other settings in the meantime. Load the page again to see them';
    if (from !== this.version) throw new Wrong(other);
    const version = { version: this.version + 1, at: new Date(now).toISOString(), settings };
    try { await this.#index.insert(version.version, { ...version, settings: JSON.stringify(settings) }, { refresh: true }); } catch (e) {
      if (!(e instanceof ConflictError)) throw e;
      await this.read();
      throw new Wrong(other);
    }
    this.versions = [version, ...this.versions].slice(0, KEPT);
    this.version = version.version;
    await this.#index.deleteWhere({ version: { lte: version.version - KEPT } }, { refresh: true });
  }
}
