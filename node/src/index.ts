import { randomBytes } from 'node:crypto';
import { setTimeout as sleep } from 'node:timers/promises';
import { BulkError, ConnectionError, type Failure, SpeirError, NotFoundError, serverError } from './errors.ts';
import { type Field, Schema } from './fields.ts';
import { type ConnectOptions, Http } from './http.ts';
import { conditions, type Find, findQuery, type Hit, Page, type Query, type Search, searchBody, type SearchResponse, type Stored, type Walk, walkBody, type Where } from './search.ts';

export { BulkError, ConflictError, ConnectionError, type Failure, SpeirError, NotFoundError, UnsupportedError } from './errors.ts';
export type { Field, FieldSettings, FieldType } from './fields.ts';
export type { ConnectOptions, RequestInfo } from './http.ts';
export { type Count, type Find, type Hit, Page, type Query, type Search, type Stored, type Test, type Walk, type Where } from './search.ts';

type Id = string | number;
export interface WriteOptions {
  /** Wait until searches can find it. Otherwise that takes up to a second. */
  refresh?: boolean;
}
export interface BulkOptions extends WriteOptions {
  /** Records per request: 1,000 unless you say, and fewer when they're large. */
  batch?: number;
}
export interface IndexOptions {
  /** What to do with fields you didn't declare: `false` (the default) keeps them without making them searchable, `'strict'` refuses the record, `true` works out a type. */
  dynamic?: boolean | 'strict';
  /** Your own analyzers: `{ analysis: { analyzer: { … } } }`. */
  settings?: Record<string, unknown>;
  /** The processor that turns what you save into the record to keep, one of those in `SPEIR_PROCESSORS`. `update` doesn't use it. */
  pipeline?: string;
}
export interface KeyOptions<T> {
  /** To recognise it by in `keys()`. */
  name: string;
  /** `'read'` is the default. `'write'` can also save and delete records, but not change or delete the index. */
  can?: 'read' | 'write';
  /** The only records it finds, for a key that reads. To everyone who uses the key, the others don't exist. */
  where?: Where<T>;
  /** More conditions, as Elasticsearch queries. */
  filter?: readonly Query[];
  /** How long it works: `'12h'`, `'30d'`. For ever, unless you say. */
  expires?: `${number}${'d' | 'h' | 'm' | 's'}`;
}
export interface KeyInfo { id: string; name: string; created: Date; expires: Date | undefined }

/** Most text to put in one bulk request. The server takes 100 MB. */
const BATCH_TEXT = 5_000_000;
const newId = () => randomBytes(15).toString('base64url');

function segment(what: string, value: unknown): string {
  if ((typeof value !== 'string' && !Number.isFinite(value)) || value === '') throw new TypeError(`${what} must be a string or a number, not ${value === '' ? 'empty' : String(value)}`);
  // URLs treat these as "here" and "up one": deleting the record ".." would delete the whole index.
  if (value === '.' || value === '..') throw new TypeError(`${what} can't be "${value}"`);
  return encodeURIComponent(value as string);
}

/** The indexes made or checked so far, by name and mapping, so that happens once however often `index()` is called. */
type Created = Map<string, Map<string, Promise<void>>>;

/** A Speir server. */
export class Speir {
  readonly #http: Http;
  readonly #created: Created = new Map();

  constructor(address = 'http://127.0.0.1:9200', options: ConnectOptions = {}) {
    this.#http = new Http(address, options);
  }

  /**
   * An index: a collection of records of one kind. With `fields`, it's created with them on first use, and fields you add
   * later are added to it. Without, it's used as it is. `In` is what you save, if a `pipeline` turns it into something else.
   */
  index<T extends object = Record<string, any>, In extends object = T>(name: string, fields?: NoInfer<{ [K in keyof T & string]?: Field }>, options?: IndexOptions): Index<T, In> {
    return new Index<T, In>(this.#http, this.#created, name, fields, options);
  }

  /** Wait until the server answers. For apps that start at the same time as it does. */
  async ready({ timeout = 30_000 } = {}): Promise<void> {
    for (const end = Date.now() + timeout; ;) {
      try { await this.#http.send('GET', '/', undefined, true); return; } catch (e) {
        if (!(e instanceof ConnectionError) || Date.now() > end) throw e;
      }
      await sleep(250);
    }
  }

  async indexes(): Promise<{ name: string; records: number; bytes: number }[]> {
    const { body } = await this.#http.send('GET', '/_cat/indices?format=json&bytes=b', undefined, true);
    return body.map((i: Record<string, string>) => ({ name: i.index, records: Number(i['docs.count']), bytes: Number(i['store.size']) }));
  }

  /** The API keys that still work. Not the keys themselves: only whoever made one has that. */
  async keys(): Promise<KeyInfo[]> {
    const { body } = await this.#http.send('GET', '/_security/api_key', undefined, true);
    return body.api_keys.map((k: any) => ({ id: k.id, name: k.name, created: new Date(k.creation), expires: k.expiration === undefined ? undefined : new Date(k.expiration) }));
  }

  /** Make a key stop working, at once. Takes the `id`, not the key. Returns whether there was one. */
  async deleteKey(id: string): Promise<boolean> {
    if (typeof id !== 'string' || !id) throw new TypeError('deleteKey needs the id of a key');
    try { await this.#http.send('DELETE', '/_security/api_key', { ids: [id] }, true); return true; } catch (e) { return absent(e, false); }
  }

  /** Anything else in the Elasticsearch API. An array is sent as one JSON per line, for `_bulk` and `_msearch`. */
  async request<R = any>(method: string, path: string, body?: unknown): Promise<R> {
    const again = method !== 'POST' || /\/_(search|count|mget|msearch|analyze|refresh)(\?|$)/.test(path);
    return (await this.#http.send(method, path, body, again)).body;
  }
}

export class Index<T extends object = Record<string, any>, In extends object = T> {
  readonly name: string;
  readonly #http: Http;
  readonly #path: string;
  readonly #schema: Schema | undefined;
  readonly #options: IndexOptions;
  readonly #created: Created;

  /** Use `speir.index(…)`. */
  constructor(http: Http, created: Created, name: string, fields?: Record<string, Field | undefined>, options: IndexOptions = {}) {
    this.#path = `/${segment('The name of an index', name)}`;
    this.name = name;
    this.#http = http;
    this.#created = created;
    this.#schema = fields && new Schema(name, fields);
    this.#options = options;
  }

  // ---- records

  /** Save a record under this id, replacing the one that's there. */
  async put(id: Id, record: In, options: WriteOptions = {}): Promise<void> {
    await this.#send('PUT', `/_doc/${segment('An id', id)}${this.#how(options)}`, record);
  }

  /** Save a record under a new id, and return the id. */
  async add(record: In, options: WriteOptions = {}): Promise<string> {
    const id = newId();
    await this.put(id, record, options);
    return id;
  }

  /** Save a record unless there's one with this id already: that's a `ConflictError`. */
  async insert(id: Id, record: In, options: WriteOptions = {}): Promise<void> {
    await this.#send('POST', `/_create/${segment('An id', id)}${this.#how(options)}`, record, false);
  }

  /** Change some fields of a record and leave the others. A `NotFoundError` if it isn't there. */
  async update(id: Id, changes: Partial<T>, options: WriteOptions = {}): Promise<void> {
    await this.#send('POST', `/_update/${segment('An id', id)}${refresh(options)}`, { doc: changes });
  }

  /** Whether there was a record to delete. */
  async delete(id: Id, options: WriteOptions = {}): Promise<boolean> {
    try { return (await this.#send('DELETE', `/_doc/${segment('An id', id)}${refresh(options)}`)).result === 'deleted'; } catch (e) { return absent(e, false); }
  }

  async get(id: Id): Promise<Stored<T> | undefined> {
    return (await this.#send('GET', `/_doc/${segment('An id', id)}`))._source;
  }

  async has(id: Id): Promise<boolean> {
    await this.#ensure();
    return (await this.#http.send('HEAD', `${this.#path}/_doc/${segment('An id', id)}`, undefined, true)).status === 200;
  }

  /** The records with these ids, in the same order. `undefined` for the ones that don't exist. */
  async getMany(ids: readonly Id[]): Promise<(Stored<T> | undefined)[]> {
    if (!ids.length) return [];
    const { docs } = await this.#send('POST', '/_mget', { ids: ids.map(String) });
    return docs.map((d: any) => { if (d.error) throw serverError(404, d.error); return d._source; });
  }

  /**
   * Save any number of records, from a list or anything else you can loop over, such as a file read line by line.
   * `id` is the field that has the id, or a function that returns it. Returns how many were saved. If the server refuses
   * some, the others are saved first and then you get a `BulkError` that lists them. It stops early if it refuses a whole batch.
   */
  async putMany(records: Iterable<In> | AsyncIterable<In>, options: BulkOptions & { id: (keyof In & string) | ((record: In) => Id) }): Promise<number> {
    const { id } = options;
    if (typeof id !== 'string' && typeof id !== 'function') throw new TypeError('putMany needs to know the ids: { id: \'sku\' } or { id: (record) => … }');
    return this.#bulk(this.#how({}), records, options, (record) => {
      if (typeof record !== 'object' || record === null) throw new TypeError(`The record is ${record === null ? 'null' : typeof record}, not an object`);
      const value = typeof id === 'function' ? id(record) : record[id] as Id;
      segment(typeof id === 'function' ? 'An id' : `The id in "${id}"`, value);
      return { id: String(value), lines: [{ index: { _id: String(value) } }, record] };
    });
  }

  /** Delete the records with these ids. Returns how many there were. */
  async deleteMany(ids: Iterable<Id> | AsyncIterable<Id>, options: BulkOptions = {}): Promise<number> {
    return this.#bulk('', ids, options, (id) => { segment('An id', id); return { id: String(id), lines: [{ delete: { _id: String(id) } }] }; });
  }

  /** Delete every record these conditions fit. Returns how many. */
  async deleteWhere(where: Where<T>, options: WriteOptions = {}): Promise<number> {
    const filter = conditions(where, this.#schema).map((c) => c.query);
    if (!filter.length) throw new TypeError('deleteWhere needs a condition. To delete everything, use clear()');
    await this.refresh(); // It works on what searches can find.
    return (await this.#send('POST', `/_delete_by_query${refresh(options)}`, { query: { bool: { filter } } })).deleted;
  }

  // ---- searching

  /** One page of results. */
  async search<K extends keyof T & string = keyof T & string, const C extends string = never>(search: Search<T, K, C> = {}): Promise<Page<Pick<Stored<T>, K & keyof Stored<T>>, C>> {
    return new Page(await this.#send('POST', '/_search', searchBody(search, this.#schema)));
  }

  /** How many records match. All of them, if you don't say which. */
  async count(find: Find<T> = {}): Promise<number> {
    return (await this.#send('POST', '/_count', { query: findQuery(find, this.#schema) })).count;
  }

  /** Every record that matches, one after the other, however many there are: `for await (const { id, record } of books.all())`. */
  async *all<K extends keyof T & string = keyof T & string>(walk: Walk<T, K> = {}): AsyncGenerator<Hit<Pick<Stored<T>, K & keyof Stored<T>>>, void, undefined> {
    const body = walkBody(walk, this.#schema);
    for (let after: unknown[] | undefined; ;) {
      const { hits: { hits } }: SearchResponse<any> = await this.#send('POST', '/_search', after ? { ...body, search_after: after } : body);
      for (const h of hits) yield { id: h._id, score: h._score, record: h._source };
      if (hits.length < body.size) return;
      after = hits.at(-1)!.sort;
    }
  }

  /** A search written the way Elasticsearch takes it. Its aggregations are in `aggs`. */
  async query(body: Record<string, unknown>): Promise<Page<Stored<T>, never>> {
    return new Page(await this.#send('POST', '/_search', body));
  }

  /** Several of those in one request. */
  async queryMany(bodies: readonly Record<string, unknown>[]): Promise<Page<Stored<T>, never>[]> {
    if (!bodies.length) return [];
    const { responses } = await this.#send('POST', '/_msearch', bodies.flatMap((b) => [{}, b]));
    return responses.map((r: any, i: number) => { if (r.error) throw serverError(r.status, r.error, `search ${i} of ${bodies.length}, counting from 0`); return new Page(r); });
  }

  /** What `search` would send, to see how it works or to build on it with `query`. */
  body(search: Search<T, any, any>): Record<string, unknown> {
    return searchBody(search, this.#schema);
  }

  // ---- the index itself

  /**
   * Make an API key for this index, for `new Speir(address, { apiKey: key })`. With `where`, whoever has it finds only
   * those records. Keep `key`, because Speir doesn't, and `id` to delete it with. Only the password can make keys.
   */
  async createKey(options: KeyOptions<T>): Promise<{ id: string; key: string }> {
    const { name, can = 'read', where, filter, expires } = options;
    if (can !== 'read' && can !== 'write') throw new TypeError(`can must be "read" or "write", not ${String(can)}`);
    const limits = [...conditions(where, this.#schema).map((c) => c.query), ...(filter ?? [])];
    // A condition that got lost on the way here would make a key that finds everything.
    for (const limit of ['where', 'filter'] as const) if (limit in options && !Object.keys(options[limit] ?? {}).length) throw new TypeError(`${limit} has no condition. Leave it out for a key that finds every record`);
    const wrong = Object.keys(options).find((k) => !['name', 'can', 'where', 'filter', 'expires'].includes(k));
    if (wrong) throw new TypeError(`There's no option "${wrong}". There are name, can, where, filter, expires`);
    if (limits.length && can === 'write') throw new TypeError('A key that finds only some of the records can\'t write. Make one key to read and another to write');
    await this.#ensure();
    const { body } = await this.#http.send('POST', '/_security/api_key', {
      name, ...(expires && { expiration: expires }),
      role_descriptors: { [can]: { indices: [{ names: [this.name], privileges: [...(can === 'write' ? ['read', 'write'] : ['read']), 'view_index_metadata'], ...(limits.length && { query: { bool: { filter: limits } } }) }] } },
    }, false);
    return { id: body.id, key: body.encoded };
  }

  /** Make everything written so far findable, now instead of within a second. */
  async refresh(): Promise<void> { await this.#send('POST', '/_refresh'); }

  async exists(): Promise<boolean> {
    return (await this.#http.send('HEAD', this.#path, undefined, true)).status === 200;
  }

  /** Delete every record. With declared fields, the index starts again with them, also if their types changed. */
  async clear(): Promise<void> {
    if (!this.#schema) throw new TypeError(`Declare the fields of ${this.name} to clear it, or use drop()`);
    await this.drop();
    await this.#ensure();
  }

  /** Delete the index and everything in it. */
  async drop(): Promise<void> {
    this.#created.delete(this.name);
    try { await this.#http.send('DELETE', this.#path, undefined, true); } catch (e) { absent(e, undefined); }
  }

  /** Create the index, or add the fields it doesn't have yet. The first request does this for you. */
  #ensure(): Promise<void> {
    if (!this.#schema) return Promise.resolve();
    const mappings = { dynamic: this.#options.dynamic ?? false, properties: this.#schema.properties };
    const key = JSON.stringify(mappings);
    let made = this.#created.get(this.name);
    if (!made) this.#created.set(this.name, made = new Map());
    let done = made.get(key);
    if (!done) made.set(key, done = this.#create(mappings).catch((e) => { made.delete(key); throw e; }));
    return done;
  }

  async #create(mappings: { properties: Record<string, unknown> }): Promise<void> {
    let there;
    try { there = await this.exists(); } catch (e) {
      if (e instanceof SpeirError && e.status === 403) return; // An API key that may not look. What it may do still works.
      throw e;
    }
    if (!there) {
      try { await this.#http.send('PUT', this.#path, { mappings, ...(this.#options.settings && { settings: this.#options.settings }) }, true); return; } catch (e) {
        if (!(e instanceof SpeirError && e.type === 'resource_already_exists_exception')) throw e;
      }
    }
    try { await this.#http.send('PUT', `${this.#path}/_mapping`, mappings, true); } catch (e) {
      if (!(e instanceof SpeirError && e.status === 403)) throw e;
      // An API key that may not change the fields. That's fine unless there's something to change.
      const { body } = await this.#http.send('GET', `${this.#path}/_mapping`, undefined, true);
      const missing = lacks(body[this.name].mappings.properties, mappings.properties);
      if (missing) throw new SpeirError(403, e.type, `${this.name} has no field "${missing}" of the type you declared, and this API key can't change its fields. Use the index once with the password first`);
    }
  }

  #how(options: WriteOptions): string {
    const { pipeline } = this.#options;
    return refresh(options) + (pipeline === undefined ? '' : `${options.refresh ? '&' : '?'}pipeline=${encodeURIComponent(pipeline)}`);
  }

  async #send(method: string, path: string, body?: unknown, again = true): Promise<any> {
    await this.#ensure();
    const send = () => this.#http.send(method, this.#path + path, body, again);
    try { return (await send()).body; } catch (e) {
      // Something else deleted the index. Make it again, as on first use.
      if (!this.#schema || !(e instanceof NotFoundError) || e.type !== 'index_not_found_exception') throw e;
      this.#created.delete(this.name);
      await this.#ensure();
      return (await send()).body;
    }
  }

  async #bulk<I>(how: string, items: Iterable<I> | AsyncIterable<I>, options: BulkOptions, prepare: (item: I) => { id: string; lines: object[] }): Promise<number> {
    const most = options.batch ?? 1000;
    if (!Number.isInteger(most) || most < 1) throw new TypeError(`batch must be a whole number from 1, not ${most}`);
    const failed: Failure[] = [];
    let saved = 0;
    let waiting: { id: string; item: I }[] = [];
    let lines: string[] = [];
    let text = 0;
    const flush = async () => {
      if (!waiting.length) return;
      const { items } = await this.#send('POST', `/_bulk${how}`, lines);
      items.forEach((result: Record<string, any>, i: number) => {
        const { status, error } = Object.values(result)[0];
        if (error) failed.push({ id: waiting[i]!.id, record: waiting[i]!.item, error: serverError(status, error) });
        else if (status !== 404) saved++;
      });
      if (items.every((r: Record<string, any>) => Object.values(r)[0].error)) throw new BulkError(saved, failed, true);
      [waiting, lines, text] = [[], [], 0];
    };
    for await (const item of items) {
      let ready;
      try { const p = prepare(item); ready = { id: p.id, lines: p.lines.map((l) => JSON.stringify(l)) }; } catch (e) {
        failed.push({ id: undefined, record: item, error: e as Error });
        continue;
      }
      const length = ready.lines.reduce((n, l) => n + l.length, 0);
      if (waiting.length === most || text + length > BATCH_TEXT) await flush();
      waiting.push({ id: ready.id, item });
      lines.push(...ready.lines);
      text += length;
    }
    await flush();
    if (options.refresh) await this.refresh();
    if (failed.length) throw new BulkError(saved, failed);
    return saved;
  }
}

const refresh = (options: WriteOptions) => (options.refresh ? '?refresh=true' : '');

/** The first declared field that an index doesn't have, or has with another type. */
function lacks(has: Record<string, any> = {}, declared: Record<string, any> = {}): string | undefined {
  for (const [name, field] of Object.entries(declared)) {
    const there = has[name];
    if (!there || (there.type ?? 'object') !== field.type) return name;
    const inside = lacks(there.properties, field.properties) ?? lacks(there.fields, field.fields);
    if (inside) return `${name}.${inside}`;
  }
  return undefined;
}

/** For requests where "it isn't there" is an answer, not a problem. */
function absent<R>(e: unknown, answer: R): R {
  if (e instanceof NotFoundError) return answer;
  throw e;
}
