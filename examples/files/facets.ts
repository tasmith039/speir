// The ways to narrow down a search, next to the results: by type, year, size, person, and what a file has.
import type { Find, Index, Query, Search } from '../../node/src/index.ts';
import type { Saved } from './record.ts';

export interface Facet { name: string; label: string; values: { value: string; count: number }[] }

interface Kind {
  label: string;
  /** Counts the files with each value. */
  count: Query;
  /** What a file has to be for one of the values, or nothing if there's no such value. */
  is: (value: string) => Query | undefined;
  /** A file has to be all of the chosen ones. Of the others, any. */
  all?: true;
}

const SIZES: Record<string, { from?: number; to?: number }> = { small: { to: 10_000 }, medium: { from: 10_000, to: 100_000 }, large: { from: 100_000, to: 1_000_000 }, huge: { from: 1_000_000 } };
const HAS: Record<string, Query> = {
  file: { bool: { must_not: [{ term: { made: true } }] } }, // Not one of the records of demo-records.ts.
  attachments: { exists: { field: 'attachments.name' } },
  password: { term: { locked: true } },
  macros: { term: { macros: true } },
};

const KINDS: Record<string, Kind> = {
  type: { label: 'Type', count: { terms: { field: 'ending', size: 50 } }, is: (value) => ({ term: { ending: value } }) },
  has: { label: 'Has', count: { filters: { filters: HAS } }, is: (value) => (Object.hasOwn(HAS, value) ? HAS[value] : undefined), all: true },
  year: {
    label: 'Year', count: { date_histogram: { field: 'date', calendar_interval: 'year', min_doc_count: 1, order: { _key: 'desc' } } },
    is: (value) => (/^[12]\d{3}$/.test(value) ? { range: { date: { gte: `${value}-01-01`, lt: `${Number(value) + 1}-01-01` } } } : undefined),
  },
  size: {
    label: 'Size', count: { range: { field: 'size', ranges: Object.entries(SIZES).map(([key, range]) => ({ key, ...range })) } },
    is: (value) => { const { from, to } = (Object.hasOwn(SIZES, value) && SIZES[value]) || {}; return from === undefined && to === undefined ? undefined : { range: { size: { ...(from !== undefined && { gte: from }), ...(to !== undefined && { lt: to }) } } }; },
  },
  person: { label: 'Person', count: { terms: { field: 'people', size: 12 } }, is: (value) => ({ term: { people: value } }) }, // Their address, because names change.
};

/** What somebody picked, from an address such as `?type=msg&type=eml&year=2026`. */
export type Chosen = Map<string, string[]>;
export const chosenIn = (query: URLSearchParams): Chosen => new Map(Object.keys(KINDS).map((name) => [name, query.getAll(name).slice(0, 50)] as const).filter(([, values]) => values.length));

/** A choice nobody can make finds nothing, instead of everything. */
const NOTHING: Query = { bool: { must_not: [{ match_all: {} }] } };
const filterFor = (chosen: Chosen, except?: string): Query[] => [...chosen].filter(([name]) => name !== except).flatMap(([name, values]) => {
  const kind = KINDS[name]!;
  const each = values.map((v) => kind.is(v) ?? NOTHING);
  return kind.all ? each : [{ bool: { should: each } }];
});

/** Speir gives a list, or an object with the names as keys. */
const valuesOf = (name: string, { buckets }: { buckets: Record<string, any>[] | Record<string, any> }) =>
  (Array.isArray(buckets) ? buckets.map((b) => ({ value: name === 'year' ? String(b.key_as_string).slice(0, 4) : String(b.key), count: b.doc_count as number })) : Object.keys(HAS).map((value) => ({ value, count: buckets[value].doc_count as number })))
    .filter(({ count }) => count);

/** Counting everything takes longest, and it's what the page starts with. So it's kept for a minute, or until something changes. */
const everything = new WeakMap<object, { facets: Facet[]; until: number }>();
export const changed = (files: Index<Saved, any>) => void everything.delete(files);

/**
 * Searches, and counts what's left for each facet. What's picked in a facet doesn't change its own counts, or the other
 * choices would be gone. That takes one more search for each facet with a choice, all at the same time.
 */
export async function searchWithFacets<K extends keyof Saved>(files: Index<Saved, any>, search: Search<Saved, K>, chosen: Chosen) {
  const find: Find<Saved> = { text: search.text, fields: search.fields, asYouType: search.asYouType } as Find<Saved>;
  const started = performance.now();
  const kept = search.text === undefined && !chosen.size ? everything.get(files) : undefined;
  const fresh = kept && kept.until > Date.now() ? kept.facets : undefined;
  const own = [...chosen.keys()].filter((name) => !KINDS[name]!.all);
  const [page, ...others] = await Promise.all([
    files.search({ ...search, filter: filterFor(chosen), ...(!fresh && { aggs: Object.fromEntries(Object.entries(KINDS).filter(([name]) => !own.includes(name)).map(([name, kind]) => [name, kind.count])) }) }),
    ...own.map((name) => files.search({ ...(search.text !== undefined && find), size: 0, filter: filterFor(chosen, name), aggs: { [name]: KINDS[name]!.count } })),
  ]);
  const aggs = Object.assign({}, page.aggs, ...others.map((o) => o.aggs));
  const facets = fresh ?? Object.entries(KINDS).map(([name, { label }]): Facet => ({ name, label, values: valuesOf(name, aggs[name]) }));
  if (!fresh && search.text === undefined && !chosen.size) everything.set(files, { facets, until: Date.now() + 60_000 });
  return { page, facets, took: Math.round(performance.now() - started) };
}
