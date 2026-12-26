// The ways to narrow down a search, next to the results: by project, type, language, year, size, person, and what a file has.
import { type Index, Page, type Query, type Speir } from '../../node/src/index.ts';
import { LANGUAGES } from './language.ts';
import type { Saved } from './record.ts';
import { type FacetName, FACETS, type Settings } from './settings.ts';
import { queryFor } from './words.ts';

export interface Facet { name: string; label: string; values: { value: string; count: number }[]; /** How many to show at first. */ several: number }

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

/** The records of demo-records.ts are all in English, and most of them were made before there was a language. */
const SPOKEN: Record<string, Query> = Object.fromEntries(LANGUAGES.map((l) => [l, l === 'en' ? { bool: { should: [{ term: { language: l } }, { term: { made: true } }] } } : { term: { language: l } }]));

export const KINDS: Record<FacetName, Kind> = {
  project: { label: 'Project', count: { terms: { field: 'project', size: 20 } }, is: (value) => ({ term: { project: value } }) },
  type: { label: 'Type', count: { terms: { field: 'ending', size: 50 } }, is: (value) => ({ term: { ending: value } }) },
  language: { label: 'Language', count: { filters: { filters: SPOKEN } }, is: (value) => (Object.hasOwn(SPOKEN, value) ? SPOKEN[value] : undefined) },
  has: { label: 'Has', count: { filters: { filters: HAS } }, is: (value) => (Object.hasOwn(HAS, value) ? HAS[value] : undefined), all: true },
  year: {
    label: 'Year', count: { date_histogram: { field: 'date', calendar_interval: 'year', min_doc_count: 1, order: { _key: 'desc' } } },
    is: (value) => (/^[12]\d{3}$/.test(value) ? { range: { date: { gte: `${value}-01-01`, lt: `${Number(value) + 1}-01-01` } } } : undefined),
  },
  size: {
    label: 'Size', count: { range: { field: 'size', ranges: Object.entries(SIZES).map(([key, range]) => ({ key, ...range })) } },
    is: (value) => { const { from, to } = (Object.hasOwn(SIZES, value) && SIZES[value]) || {}; return from === undefined && to === undefined ? undefined : { range: { size: { ...(from !== undefined && { gte: from }), ...(to !== undefined && { lt: to }) } } }; },
  },
  person: { label: 'Person', count: { terms: { field: 'people', size: 20 } }, is: (value) => ({ term: { people: value } }) }, // Their address, because names change.
};

/** What somebody picked, from an address such as `?type=msg&type=eml&year=2026`. */
export type Chosen = Map<FacetName, string[]>;
export const chosenIn = (query: URLSearchParams): Chosen => new Map(FACETS.map((name) => [name, query.getAll(name).slice(0, 50)] as const).filter(([, values]) => values.length));

/** A choice nobody can make finds nothing, instead of everything. */
const NOTHING: Query = { bool: { must_not: [{ match_all: {} }] } };
const filterFor = (chosen: Chosen, except?: FacetName): Query[] => [...chosen].filter(([name]) => name !== except).flatMap(([name, values]) => {
  const kind = KINDS[name];
  const each = values.map((v) => kind.is(v) ?? NOTHING);
  return kind.all ? each : [{ bool: { should: each } }];
});

/** Speir gives a list, or an object with the names as keys. */
const valuesOf = (name: string, { buckets }: { buckets: Record<string, any>[] | Record<string, any> }) =>
  (Array.isArray(buckets) ? buckets.map((b) => ({ value: name === 'year' ? String(b.key_as_string).slice(0, 4) : String(b.key), count: b.doc_count as number })) : Object.keys(name === 'has' ? HAS : SPOKEN).map((value) => ({ value, count: buckets[value].doc_count as number })).sort((a, b) => (name === 'has' ? 0 : b.count - a.count)))
    .filter(({ count }) => count);

/** Counting everything takes longest, and it's what the page starts with. So it's kept for a minute, or until something changes. */
let everything = new WeakMap<Speir, { counts: Map<FacetName, Facet['values']>; until: number }>();
/** People with keys of their own have other counts, and those change too. */
export const changed = () => { everything = new WeakMap(); };
/** The index is made when it's used first. */
const there = new WeakMap<Speir, Promise<unknown>>();

export interface Asked { text?: string; chosen: Chosen; settings: Settings; select: readonly (keyof Saved & string)[]; size: number; /** Without the facets, for a list alone. */ alone?: boolean; /** Where an earlier part of the list ended: its `next`. */ after?: unknown[] }

/**
 * Searches, and counts what's left for each facet. What's picked in a facet doesn't change its own counts, or the other
 * choices would be gone. That takes one more search for each facet with a choice, all at the same time.
 */
export async function searchWithFacets(speir: Speir, files: Index<Saved, any>, { text, chosen, settings, select, size, alone, after }: Asked) {
  if (!there.has(speir)) there.set(speir, files.search({ size: 0 }).catch((e) => { there.delete(speir); throw e; }));
  await there.get(speir);
  const started = performance.now();
  const send = (body: object) => speir.request('POST', `/${files.name}/_search`, body);
  const query = text ? [queryFor(text, settings)] : [];
  const look = (filter: Query[]): Query => ({ bool: { ...(query.length && { must: query }), filter } });

  const all = !query.length && !chosen.size;
  const kept = all ? everything.get(speir) : undefined;
  const fresh = kept && kept.until > Date.now() ? kept.counts : undefined;
  // Inside a project, there are no others to pick.
  const offered = settings.facets.filter(({ name }) => name !== 'project' || !chosen.has('project'));
  // What's kept is for everybody, whichever facets they see.
  const shown = alone || fresh ? [] : all ? [...FACETS] : offered.map((f) => f.name);
  const own = shown.filter((name) => chosen.has(name) && !KINDS[name].all);
  // The best or the newest first. Of those that are the same, the one that was saved first, so that a next part can go on
  // exactly where this one ends. That has no limit, and the thousandth part takes as long as the first.
  const sort = [query.length ? { _score: 'desc' } : { date: 'desc' }, '_doc'];
  const [found, ...others] = await Promise.all([
    send({ query: look(filterFor(chosen)), size, _source: select, sort, ...(after && { search_after: after }), aggs: Object.fromEntries(shown.filter((name) => !own.includes(name)).map((name) => [name, KINDS[name].count])) }),
    ...own.map((name) => send({ query: look(filterFor(chosen, name)), size: 0, aggs: { [name]: KINDS[name].count } })),
  ]);
  const page = new Page<Pick<Saved, typeof select[number]>>(found);
  const next: unknown[] | undefined = page.hits.length === size ? found.hits.hits.at(-1).sort : undefined;
  const aggs = Object.assign({}, page.aggs, ...others.map((o) => new Page(o).aggs));
  const counts = fresh ?? new Map(shown.map((name) => [name, valuesOf(name, aggs[name])] as const));
  if (all && !alone && !fresh) everything.set(speir, { counts, until: Date.now() + 60_000 });
  const facets = alone ? [] : offered.map(({ name, values }): Facet => ({ name, label: KINDS[name].label, values: counts.get(name)!, several: values }));
  return { page, next, facets, took: Math.round(performance.now() - started) };
}
