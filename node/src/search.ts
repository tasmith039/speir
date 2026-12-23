import type { Schema } from './fields.ts';

/** A record as it comes back: JSON has no dates, so they're strings. */
export type Stored<T> = 0 extends 1 & T ? T : T extends { toJSON(): infer J } ? J : T extends readonly (infer E)[] ? Stored<E>[] : T extends object ? { [K in keyof T]: Stored<T[K]> } : T;

type Path<T> = (keyof T & string) | `${string}.${string}`;
type Scalar<V> = V extends readonly (infer E)[] ? Scalar<E> : V extends string ? V | Date : V extends number ? V | string | Date : V extends boolean ? boolean : V extends Date ? Date | string | number : never;
type OneOrMore<V> = V | null | readonly (V | null)[];
interface Compare<V> { gt?: V; gte?: V; lt?: V; lte?: V; not?: OneOrMore<V> }

/** A value, a list (any of them), `null` (has no value), a range, or `{ not: … }`. */
export type Test<V> = OneOrMore<V> | Compare<V>;
export type Where<T> = { [K in keyof T & string]?: Test<Scalar<T[K]>> } & { [path: `${string}.${string}`]: Test<string | number | boolean | Date> };

/** A query as Elasticsearch writes it. */
export type Query = Record<string, unknown>;

export interface Find<T> {
  /** What the person typed. */
  text?: string;
  /** Where to look for it, most important with a weight: `['title^3', 'author']`. Without this: every declared text field. */
  fields?: readonly (Path<T> | `${Path<T>}^${number}`)[];
  /** Whether a record needs all the words (the default) or any of them. */
  match?: 'all' | 'any';
  /** Forgive misspelt words: one letter in words of 3 to 5, two in longer ones. On unless you turn it off. */
  typos?: boolean;
  /** Treat the last word as unfinished, for results that update with every key. */
  asYouType?: boolean;
  /** Conditions that all have to hold. */
  where?: Where<T>;
  /** More conditions, as Elasticsearch queries. */
  filter?: readonly Query[];
}

type Sort<T> = Path<T> | `-${Path<T>}` | '_score' | '_doc' | Query;

export interface Search<T, K extends string = string, C extends string = string> extends Find<T> {
  /** `'price'` for lowest first, `'-price'` for highest first, or several. Without this: best match first. */
  sort?: Sort<T> | readonly Sort<T>[];
  /** The first page is 1. */
  page?: number;
  /** Records per page: 10 unless you say. */
  size?: number;
  /** Return only these fields. */
  select?: readonly K[];
  /** How many records have each value of a field, most common first: `['genre']`, or `{ genre: 50 }` for up to 50 values instead of 10. */
  counts?: readonly C[] | Readonly<Record<C, number>>;
  /** More aggregations, as Elasticsearch writes them. */
  aggs?: Record<string, Query>;
}

export interface Walk<T, K extends string = string> extends Find<T> {
  sort?: Sort<T> | readonly Sort<T>[];
  select?: readonly K[];
  /** Records per request: 1,000 unless you say. */
  batch?: number;
}

export interface Hit<R> { id: string; score: number | null; record: R }
export interface Count { value: string | number | boolean; count: number }

/** What a search found. */
export class Page<R, C extends string = string> {
  /** How many records match, on every page together. */
  readonly total: number;
  readonly hits: Hit<R>[];
  readonly counts: Record<C, Count[]>;
  /** The results of `aggs`, as Elasticsearch returns them. */
  readonly aggs: Record<string, any>;
  /** How long the server took, in milliseconds. */
  readonly took: number;
  constructor(response: SearchResponse<R>) {
    const { counts, rest } = splitAggregations(response.aggregations);
    this.total = response.hits.total?.value ?? response.hits.hits.length;
    this.hits = response.hits.hits.map((h) => ({ id: h._id, score: h._score, record: h._source }));
    this.counts = counts as Record<C, Count[]>;
    this.aggs = rest;
    this.took = response.took;
  }
  /** Just the records, without ids and scores. */
  get records(): R[] { return this.hits.map((h) => h.record); }
}

export interface SearchResponse<R> {
  took: number;
  hits: { total?: { value: number }; hits: { _id: string; _score: number | null; _source: R; sort?: unknown[] }[] };
  aggregations?: Record<string, any>;
}

const FIND = ['text', 'fields', 'match', 'typos', 'asYouType', 'where', 'filter'];
const SEARCH = [...FIND, 'sort', 'page', 'size', 'select', 'counts', 'aggs'];
const WALK = [...FIND, 'sort', 'select', 'batch'];
const COUNTS = 'counts:';

/** A misspelt option would otherwise be ignored, and the search would find too much. */
function check(options: object, allowed: string[]): void {
  const wrong = Object.keys(options).find((k) => !allowed.includes(k));
  if (wrong) throw new TypeError(`There's no option "${wrong}". There are ${allowed.join(', ')}`);
}

function whole(name: string, value: number, least: number): number {
  if (!Number.isInteger(value) || value < least) throw new TypeError(`${name} must be a whole number from ${least}, not ${value}`);
  return value;
}

/** Null and undefined would change what a condition means without an error, so they're refused where they aren't allowed. */
function value(path: string, v: unknown): unknown {
  if (v instanceof Date ? !Number.isNaN(v.getTime()) : ['string', 'boolean'].includes(typeof v) || Number.isFinite(v)) return v;
  throw new TypeError(`The condition on "${path}" has ${v === null ? 'null' : v instanceof Date ? 'an invalid date' : typeof v === 'object' ? 'an object' : String(v)} where it needs a value` + (v === undefined ? '. Leave the condition out if there isn\'t one' : ''));
}

const missing = (field: string): Query => ({ bool: { must_not: [{ exists: { field } }] } });

function test(path: string, t: unknown, schema?: Schema): Query[] {
  if (t === null) { schema?.typeOf(path); return [missing(path)]; }
  if (Array.isArray(t)) {
    const values = t.filter((v) => v !== null).map((v) => value(path, v));
    schema?.whole(path, 'filter on');
    const any = { terms: { [path]: values } };
    return [values.length < t.length ? { bool: { should: [any, missing(path)], minimum_should_match: 1 } } : any];
  }
  if (typeof t !== 'object' || t instanceof Date) {
    const term = { term: { [path]: value(path, t) } };
    schema?.whole(path, 'filter on');
    return [term];
  }
  const { not, ...range } = t as Record<string, unknown>;
  const wrong = Object.keys(range).find((k) => !['gt', 'gte', 'lt', 'lte'].includes(k));
  if (wrong) throw new TypeError(`The condition on "${path}" can have gt, gte, lt, lte and not, but not "${wrong}"`);
  const out: Query[] = [];
  if (Object.keys(range).length) {
    schema?.whole(path, 'filter on');
    out.push({ range: { [path]: Object.fromEntries(Object.entries(range).map(([k, v]) => [k, value(path, v)])) } });
  }
  if ('not' in t) {
    if (not === undefined) value(path, not);
    out.push({ bool: { must_not: test(path, not, schema) } });
  }
  if (!out.length) throw new TypeError(`The condition on "${path}" is empty`);
  return out;
}

export function conditions(where: object | undefined, schema?: Schema): { path: string; query: Query }[] {
  return Object.entries(where ?? {}).flatMap(([path, t]) => {
    if (t === undefined) value(path, t);
    return test(path, t, schema).map((query) => ({ path, query }));
  });
}

/**
 * Each word may be in any of the fields, which one `multi_match` can't do and also forgive typos. `zero_terms_query` lets
 * a piece the analyzer drops, like the & in "salt & pepper", ask for nothing.
 */
function words(find: Find<any>, schema?: Schema): Query[] {
  const text = find.text;
  if (text === undefined) return [];
  if (typeof text !== 'string') throw new TypeError(`text must be a string, not ${text === null ? 'null' : typeof text}`);
  const fields = (find.fields as readonly string[] | undefined) ?? schema?.textFields() ?? [];
  if (!fields.length) throw new TypeError('Say which fields to look in: { text, fields: [\'title^3\', \'author\'] }');
  for (const f of schema ? fields : []) {
    const path = f.split('^')[0]!;
    const type = schema!.typeOf(path);
    if (type !== 'text' && type !== 'keyword') throw new TypeError(`Can't look for words in "${path}", a field of type ${type}. Use \`where\``);
  }
  const list = text.split(/\s+/).filter(Boolean);
  return list.map((word, i) => {
    const match = { multi_match: { query: word, fields, operator: 'and', ...(find.match !== 'any' && { zero_terms_query: 'all' }), ...(find.typos !== false && { fuzziness: 'AUTO' }) } };
    const unfinished = find.asYouType && i === list.length - 1 && !/\s$/.test(text);
    return unfinished ? { bool: { should: [match, { multi_match: { query: word, fields, type: 'bool_prefix', operator: 'and' } }], minimum_should_match: 1 } } : match;
  });
}

function bool(find: Find<any>, filter: Query[], schema?: Schema): Query {
  const found = words(find, schema);
  if (find.match !== undefined && find.match !== 'all' && find.match !== 'any') throw new TypeError('match must be "all" or "any"');
  if (!found.length && !filter.length) return { match_all: {} };
  return { bool: { ...(found.length && (find.match === 'any' ? { should: found, minimum_should_match: 1 } : { must: found })), ...(filter.length && { filter }) } };
}

export function findQuery(find: Find<any>, schema?: Schema): Query {
  check(find, FIND);
  return bool(find, [...conditions(find.where, schema).map((c) => c.query), ...(find.filter ?? [])], schema);
}

function sorting(sort: Search<any>['sort'], schema?: Schema): unknown[] {
  return (Array.isArray(sort) ? sort : sort === undefined ? [] : [sort]).map((s) => {
    if (typeof s !== 'string' || s === '_score' || s === '_doc') return s;
    const path = s.replace(/^-/, '');
    schema?.whole(path, 'sort by');
    return { [path]: s === path ? 'asc' : 'desc' };
  });
}

/** The Elasticsearch search for a page of results. */
export function searchBody(search: Search<any, any, any>, schema?: Schema): Record<string, unknown> {
  check(search, SEARCH);
  const { page = 1, size = 10, select, counts = [], aggs } = search;
  const sort = sorting(search.sort, schema);
  const wanted: [string, number][] = Array.isArray(counts) ? counts.map((c) => [c, 10]) : Object.entries(counts as Record<string, number>);
  for (const [path] of wanted) schema?.whole(path, 'count by');

  // A field's own condition mustn't shrink its counts, or a sidebar would lose every choice but the one picked. So
  // conditions on counted fields apply after counting, and each count applies the ones on the other fields itself.
  const all = conditions(search.where, schema);
  const isCounted = (path: string) => wanted.some(([c]) => c === path);
  const later = all.filter((c) => isCounted(c.path));
  const given = [...all.filter((c) => !isCounted(c.path)).map((c) => c.query), ...(search.filter ?? [])];
  const within = (queries: Query[], inner: Record<string, Query>): Query => ({ filter: { bool: { filter: queries } }, aggs: inner });

  const asked: Record<string, Query> = Object.fromEntries(wanted.map(([path, size]) => {
    const terms = { terms: { field: path, size: whole(`The size of counts for "${path}"`, size, 1) } };
    const others = later.filter((c) => c.path !== path).map((c) => c.query);
    return [COUNTS + path, others.length ? within(others, { values: terms }) : terms];
  }));
  if (aggs && later.length) asked[COUNTS] = within(later.map((c) => c.query), aggs);
  else Object.assign(asked, aggs);

  return {
    query: bool(search, given, schema),
    ...(later.length && { post_filter: { bool: { filter: later.map((c) => c.query) } } }),
    ...(sort.length && { sort }),
    ...(select && { _source: select }),
    ...(Object.keys(asked).length && { aggs: asked }),
    from: (whole('page', page, 1) - 1) * whole('size', size, 0),
    size,
  };
}

function splitAggregations(aggregations: Record<string, any> = {}): { counts: Record<string, Count[]>; rest: Record<string, any> } {
  const counts: Record<string, Count[]> = {};
  const rest: Record<string, any> = {};
  for (const [name, result] of Object.entries(aggregations)) {
    if (name === COUNTS) { const { doc_count: _, ...inner } = result; Object.assign(rest, inner); }
    else if (name.startsWith(COUNTS)) {
      counts[name.slice(COUNTS.length)] = (result.buckets ?? result.values.buckets).map((b: { key: string | number; key_as_string?: string; doc_count: number }) => ({ value: b.key_as_string === 'true' ? true : b.key_as_string === 'false' ? false : b.key_as_string ?? b.key, count: b.doc_count }));
    } else rest[name] = result;
  }
  return { counts, rest };
}

/** The Elasticsearch search for one batch of everything that matches. `_doc` breaks ties, so no record is skipped or repeated. */
export function walkBody(walk: Walk<any, any>, schema?: Schema): Record<string, unknown> & { size: number } {
  check(walk, WALK);
  const { sort, select, batch = 1000, ...find } = walk;
  return { query: findQuery(find, schema), sort: [...sorting(sort, schema), '_doc'], ...(select && { _source: select }), size: whole('batch', batch, 1) };
}
