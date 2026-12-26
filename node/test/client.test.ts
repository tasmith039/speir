import assert from 'node:assert/strict';
import { createServer } from 'node:http';
import { after, before, beforeEach, describe, test } from 'node:test';
import { inspect } from 'node:util';
import { BulkError, ConflictError, ConnectionError, type Index, Speir, SpeirError, NotFoundError, type RequestInfo, UnsupportedError } from '../src/index.ts';
import { links, processor } from '../src/processor.ts';
import { freePort, Server } from './server.ts';

interface Book { id: string; title: string; author: string; genre: string; tags: string[]; year: number; price?: number; inStock: boolean; added: Date; publisher?: { name: string; city: string } }

const BOOKS: Book[] = ([
  ['1', 'The Left Hand of Darkness', 'Ursula K. Le Guin', 'Science Fiction', ['classic', 'winter'], 1969, 9.5, true],
  ['2', 'A Wizard of Earthsea', 'Ursula K. Le Guin', 'Fantasy', ['classic', 'magic'], 1968, 8, true],
  ['3', 'The Dispossessed', 'Ursula K. Le Guin', 'Science Fiction', ['classic'], 1974, 11, false],
  ['4', 'Heart of Darkness', 'Joseph Conrad', 'Classics', ['classic', 'river'], 1899, 5, true],
  ['5', 'Jonathan Strange & Mr Norrell', 'Susanna Clarke', 'Fantasy', ['magic'], 2004, 14, true],
  ['6', 'Piranesi', 'Susanna Clarke', 'Fantasy', ['magic', 'sea'], 2020, undefined, false],
] as const).map(([id, title, author, genre, tags, year, price, inStock]) => ({ id, title, author, genre, tags: [...tags], year, price, inStock, added: new Date(Date.UTC(year, 0, 1)) }));

const FIELDS = {
  title: { type: 'text', fields: { raw: 'keyword' } }, author: { type: 'text', fields: { raw: 'keyword' } }, genre: 'keyword', tags: 'keyword',
  year: 'integer', price: 'double', inStock: 'boolean', added: 'date', publisher: { properties: { name: 'text', city: 'keyword' } },
} as const;

const server = new Server();
let speir: Speir;
let books: Index<Book>;
let n = 0;
before(async () => { speir = new Speir((await server.start()).address); });
after(() => server.end());
beforeEach(async () => {
  books = speir.index<Book>(`books-${n++}`, FIELDS);
  await books.putMany(BOOKS, { id: 'id', refresh: true });
});
const ids = (page: { hits: { id: string }[] }) => page.hits.map((h) => h.id);
const found = async (...args: Parameters<typeof books.search>) => ids(await books.search(...args)).sort();

describe('records', () => {
  test('come back as they were saved', async () => {
    const book = await books.get('1');
    assert.deepEqual(book, JSON.parse(JSON.stringify(BOOKS[0])));
    assert.equal(book!.added.slice(0, 4), '1969'); // typed as the string it is
    assert.equal(await books.get('nope'), undefined);
    assert.deepEqual((await books.getMany(['6', 'nope', '1'])).map((b) => b?.title), ['Piranesi', undefined, 'The Left Hand of Darkness']);
    assert.deepEqual(await books.getMany([]), []);
    assert.deepEqual([await books.has('1'), await books.has('nope')], [true, false]);
  });

  test('put replaces, update changes, insert refuses, delete says whether', async () => {
    const book = BOOKS[0]!;
    await books.put('1', { ...book, price: 1 });
    await books.update('1', { year: 1970 });
    assert.deepEqual([(await books.get('1'))!.price, (await books.get('1'))!.year, (await books.get('1'))!.title], [1, 1970, book.title]);
    await assert.rejects(books.insert('1', book), ConflictError);
    await assert.rejects(books.update('nope', { year: 1 }), NotFoundError);
    assert.equal(await books.has('nope'), false);
    await books.insert('new', book);
    assert.deepEqual([await books.delete('new'), await books.delete('new')], [true, false]);
    const id = await books.add(book, { refresh: true });
    assert.equal((await books.get(id))!.title, book.title);
    assert.equal(await books.count(), 7);
  });

  test('any id works, except the two a URL would read as a folder', async () => {
    for (const id of ['a/b', '?x=1', '#', 'ü 😀', '%2e%2e', '...', '_doc', 'a+b', '-', '0', 7]) {
      await books.put(id, BOOKS[0]!);
      assert.ok(await books.has(id), String(id));
      assert.ok(await books.get(id), String(id));
      assert.equal(await books.delete(id), true, String(id));
    }
    for (const id of ['.', '..', '', undefined, null, NaN, {}] as any[]) {
      for (const act of [() => books.get(id), () => books.put(id, BOOKS[0]!), () => books.delete(id), () => books.update(id, {}), () => books.deleteMany([id])]) await assert.rejects(act, (e) => e instanceof TypeError || e instanceof BulkError, String(id));
    }
    assert.throws(() => speir.index('..'), TypeError);
    await books.refresh();
    assert.equal(await books.count(), 6);
  });
});

describe('many at once', () => {
  test('takes lists, generators and streams, in batches', async () => {
    const seen: RequestInfo[] = [];
    const watched = new Speir(server.address, { onRequest: (r) => seen.push(r) }).index<{ sku: number; name: string }>(`many-${n++}`, { sku: 'integer', name: 'text' });
    async function* lines() { for (let sku = 0; sku < 2500; sku++) yield { sku, name: `thing ${sku}` }; }
    assert.equal(await watched.putMany(lines(), { id: 'sku', refresh: true }), 2500);
    assert.equal(seen.filter((r) => r.path.endsWith('/_bulk')).length, 3);
    assert.equal(await watched.count(), 2500);
    assert.equal(await watched.putMany(new Set([{ sku: 1, name: 'x' }]), { id: (r) => `n${r.sku}` }), 1);
    assert.equal(await watched.putMany([], { id: 'sku' }), 0);
    assert.equal(await watched.deleteMany([1, 2, 'nope'], { refresh: true }), 2);
    assert.equal(await watched.count(), 2499);
  });

  test('saves the good ones and lists the bad ones', async () => {
    const e: BulkError = await books.putMany([{ ...BOOKS[0]!, id: 'a' }, { ...BOOKS[0]!, id: 'b', year: 'long ago' as any }, { ...BOOKS[0]!, id: undefined as any }, null as any, { ...BOOKS[0]!, id: 'c' }], { id: 'id' }).then(() => assert.fail(), (e) => e);
    assert.ok(e instanceof BulkError);
    assert.deepEqual([e.saved, e.stopped, e.failed.length], [2, false, 3]);
    const refused = e.failed.find((f) => f.id === 'b')!;
    assert.equal((refused.error as SpeirError).status, 400);
    assert.equal((refused.record as any).year, 'long ago');
    assert.match(e.message, /^3 failed and 2 worked/);
    assert.deepEqual([await books.has('a'), await books.has('b'), await books.has('c')], [true, false, true]);
  });

  test('gives up when a whole batch is refused', async () => {
    let read = 0;
    function* bad() { for (; read < 1000; read++) yield { ...BOOKS[0]!, id: `x${read}`, year: 'no' as any }; }
    await assert.rejects(books.putMany(bad(), { id: 'id', batch: 10 }), (e: any) => e.stopped && e.failed.length === 10);
    assert.ok(read < 20, `${read}`);
  });

  test('large records go in smaller batches', async () => {
    const big = speir.index<{ id: number; text: string }>(`big-${n++}`, { id: 'integer' });
    const list = Array.from({ length: 60 }, (_, id) => ({ id, text: 'x'.repeat(2_500_000) }));
    assert.equal(await big.putMany(list, { id: 'id', refresh: true }), 60); // 150 MB, more than one request may have
    assert.equal((await big.get(59))!.text.length, 2_500_000);
  });
});

describe('search', () => {
  test('finds all the words, in any of the fields, with typos', async () => {
    assert.deepEqual(await found({ text: 'darkness' }), ['1', '4']);
    assert.deepEqual(await found({ text: 'DRAKNESS le guin' }), ['1']);
    assert.deepEqual(await found({ text: 'drakness', typos: false }), []);
    assert.deepEqual(await found({ text: 'darkness wizard' }), []);
    assert.deepEqual(await found({ text: 'darkness wizard', match: 'any' }), ['1', '2', '4']);
    assert.deepEqual(await found({ text: 'clarke', fields: ['title'] }), []);
    assert.deepEqual(await found({ text: 'strange & norrell' }), ['5']);
    assert.deepEqual(await found({ text: 'strange & zzzzzz', match: 'any' }), ['5']);
    for (const text of ['', '   ']) assert.equal((await books.search({ text })).total, 6);
  });

  test('best match first, and a weight changes what best means', async () => {
    await books.putMany([{ ...BOOKS[0]!, id: 't', title: 'Winter', author: 'Someone' }, { ...BOOKS[0]!, id: 'a', title: 'Someone', author: 'Winter' }], { id: 'id', refresh: true });
    assert.deepEqual(ids(await books.search({ text: 'winter', fields: ['title^5', 'author'] })), ['t', 'a']);
    const page = await books.search({ text: 'winter', fields: ['title', 'author^5'] });
    assert.deepEqual(ids(page), ['a', 't']);
    assert.ok(page.hits[0]!.score! > page.hits[1]!.score!);
  });

  test('as you type', async () => {
    assert.deepEqual(await found({ text: 'ear' }), []);
    assert.deepEqual(await found({ text: 'wizard ear', asYouType: true }), ['2']);
    assert.deepEqual(await found({ text: 'wizrd ear', asYouType: true }), ['2']);
    assert.deepEqual(await found({ text: 'piranezi', asYouType: true }), ['6']); // finished, but misspelt
    assert.deepEqual(await found({ text: 'ear ', asYouType: true }), []); // the space finishes the word
    assert.deepEqual(await found({ text: 'strange &', asYouType: true }), ['5']);
  });

  test('where', async () => {
    const cases: [any, string[]][] = [
      [{ genre: 'Fantasy' }, ['2', '5', '6']],
      [{ genre: ['Fantasy', 'Classics'] }, ['2', '4', '5', '6']],
      [{ genre: [] }, []],
      [{ genre: 'Fantasy', inStock: true }, ['2', '5']],
      [{ tags: 'magic' }, ['2', '5', '6']],
      [{ year: { gte: 1969, lt: 2004 } }, ['1', '3']],
      [{ year: { gt: 1969, not: 2004 } }, ['3', '6']],
      [{ genre: { not: ['Fantasy', 'Classics'] } }, ['1', '3']],
      [{ price: null }, ['6']],
      [{ price: { not: null } }, ['1', '2', '3', '4', '5']],
      [{ price: [5, null] }, ['4', '6']],
      [{ price: { not: [5, null] } }, ['1', '2', '3', '5']],
      [{ added: { gte: new Date(Date.UTC(2004, 0, 1)) } }, ['5', '6']],
      [{ added: new Date(Date.UTC(2004, 0, 1)) }, ['5']],
      [{ added: { gte: 'now-10y' } }, ['6']],
      [{ 'title.raw': 'Piranesi' }, ['6']],
      [{ title: null }, []],
      [{}, ['1', '2', '3', '4', '5', '6']],
    ];
    for (const [where, want] of cases) {
      assert.deepEqual(await found({ where }), want, inspect(where));
      assert.equal(await books.count({ where }), want.length, inspect(where));
      assert.deepEqual((await Array.fromAsync(books.all({ where }))).map((h) => h.id).sort(), want, inspect(where));
    }
    assert.deepEqual(await found({ text: 'darkness', where: { inStock: true }, filter: [{ prefix: { 'title.raw': 'Heart' } }] }), ['4']);
  });

  test('sort, pages and select', async () => {
    assert.deepEqual(ids(await books.search({ sort: '-year', size: 3 })), ['6', '5', '3']);
    assert.deepEqual(ids(await books.search({ sort: '-year', size: 3, page: 2 })), ['1', '2', '4']);
    assert.deepEqual(ids(await books.search({ sort: 'price' })), ['4', '2', '1', '3', '5', '6']); // no price: last
    assert.deepEqual(ids(await books.search({ sort: ['genre', '-title.raw'] })), ['4', '6', '5', '2', '1', '3']);
    const page = await books.search({ sort: 'year', size: 1, select: ['title', 'year'] });
    assert.deepEqual([page.total, page.records], [6, [{ title: 'Heart of Darkness', year: 1899 }]]);
    assert.deepEqual(Object.keys(JSON.parse(JSON.stringify(page))).sort(), ['aggs', 'counts', 'hits', 'took', 'total']);
  });

  test('counts, and a field\'s own condition doesn\'t shrink its counts', async () => {
    const all = await books.search({ size: 0, counts: ['genre', 'inStock', 'year'] });
    assert.deepEqual(all.counts.genre, [{ value: 'Fantasy', count: 3 }, { value: 'Science Fiction', count: 2 }, { value: 'Classics', count: 1 }]);
    assert.deepEqual(all.counts.inStock, [{ value: true, count: 4 }, { value: false, count: 2 }]);
    assert.equal(typeof all.counts.year[0]!.value, 'number');

    const picked = await books.search({ where: { genre: 'Fantasy', inStock: true, year: { gte: 1960 } }, counts: ['genre', 'inStock'], aggs: { cheapest: { min: { field: 'price' } } } });
    assert.deepEqual(ids(picked).sort(), ['2', '5']);
    assert.equal(picked.total, 2);
    assert.deepEqual(picked.counts.genre, [{ value: 'Fantasy', count: 2 }, { value: 'Science Fiction', count: 1 }]); // in stock, since 1960
    assert.deepEqual(picked.counts.inStock, [{ value: true, count: 2 }, { value: false, count: 1 }]); // fantasy, since 1960
    assert.equal(picked.aggs.cheapest.value, 8); // of what was found
    assert.equal((await books.search({ counts: { genre: 1 } })).counts.genre.length, 1);
    assert.equal((await books.search({ text: 'darkness', aggs: { newest: { max: { field: 'year' } } } })).aggs.newest.value, 1969);
  });

  test('all reads everything once, also when many share a sort value', async () => {
    const many = speir.index<{ id: number; group: string }>(`walk-${n++}`, { id: 'integer', group: 'keyword' });
    await many.putMany(Array.from({ length: 1234 }, (_, id) => ({ id, group: `g${id % 3}` })), { id: 'id', refresh: true });
    for (const walk of [{}, { sort: 'group' as const }, { sort: '-group' as const, batch: 100 }, { sort: '-id' as const, batch: 1234 }]) {
      const seen = await Array.fromAsync(many.all(walk));
      assert.deepEqual([seen.length, new Set(seen.map((h) => h.id)).size], [1234, 1234]);
    }
    assert.deepEqual((await Array.fromAsync(many.all({ where: { group: 'g1' }, sort: '-id', select: ['id'], batch: 7 })))[0]!.record, { id: 1231 });
  });

  test('Elasticsearch searches go as they are', async () => {
    const page = await books.query({ query: { match_phrase: { title: 'left hand' } }, aggs: { y: { stats: { field: 'year' } } } });
    assert.deepEqual([ids(page), page.aggs.y.min], [['1'], 1969]);
    assert.deepEqual((await books.queryMany([{ query: { term: { genre: 'Fantasy' } } }, { size: 0 }])).map((p) => p.total), [3, 6]);
    await assert.rejects(books.queryMany([{}, { sort: 'nope' }]), /search 1 of 2/);
    const search = { text: 'darkness', where: { genre: 'Fantasy' }, counts: ['genre'] } as const;
    assert.equal((await books.query(books.body(search))).total, (await books.search(search)).total);
  });

  test('deleteWhere sees what was just written, and needs a condition', async () => {
    await books.put('7', { ...BOOKS[0]!, genre: 'Fantasy' });
    assert.equal(await books.deleteWhere({ genre: 'Fantasy' }, { refresh: true }), 4);
    assert.equal(await books.count(), 3);
    await assert.rejects(books.deleteWhere({}), TypeError);
    await assert.rejects(books.deleteWhere(undefined as any), TypeError);
    await assert.rejects(books.deleteWhere({ genre: undefined }), TypeError);
  });
});

test('mistakes are errors, not other answers', async () => {
  const wrong: [any, RegExp][] = [
    [{ wehre: { genre: 'x' } }, /no option "wehre"/],
    [{ where: { gnere: 'x' } }, /no field "gnere"/],
    [{ where: { genre: undefined } }, /"genre" has undefined/],
    [{ where: { genre: ['a', undefined] } }, /"genre" has undefined/],
    [{ where: { year: { gte: undefined } } }, /"year" has undefined/],
    [{ where: { year: { gte: null } } }, /"year" has null/],
    [{ where: { year: NaN } }, /"year" has NaN/],
    [{ where: { year: { gte: Number('x') } } }, /"year" has NaN/],
    [{ where: { added: { gte: new Date('x') } } }, /invalid date/],
    [{ where: { year: {} } }, /is empty/],
    [{ where: { year: { min: 1 } } }, /not "min"/],
    [{ where: { year: { not: undefined } } }, /"year" has undefined/],
    [{ where: { title: 'Piranesi' } }, /Use "title.raw"/],
    [{ where: { title: { not: 'Piranesi' } } }, /Use "title.raw"/],
    [{ where: { 'publisher.name': 'Ace' } }, /raw: 'keyword'/],
    [{ where: { publisher: 'Ace' } }, /it's an object/],
    [{ sort: 'title' }, /Use "title.raw"/],
    [{ sort: '-nope' }, /no field "nope"/],
    [{ counts: ['title'] }, /Use "title.raw"/],
    [{ counts: { genre: 0 } }, /whole number from 1/],
    [{ text: 'x', fields: ['nope^2'] }, /no field "nope"/],
    [{ text: 'x', fields: ['year'] }, /Can't look for words/],
    [{ text: 'x', fields: [] }, /which fields/],
    [{ text: 'x', match: 'some' }, /match must be/],
    [{ text: 5 }, /must be a string/],
    [{ page: 0 }, /page must be/],
    [{ page: NaN }, /page must be/],
    [{ size: '5' }, /size must be/],
    [{ page: 1001 }, /window is too large/],
    [{ filter: [{ geo_distance: {} }] }, /geo_distance/],
  ];
  for (const [search, message] of wrong) await assert.rejects(books.search(search), message, inspect(search));
  await assert.rejects(books.count({ sort: 'year' } as any), /no option "sort"/);
  await assert.rejects(Array.fromAsync(books.all({ page: 2 } as any)), /no option "page"/);
  await assert.rejects(books.putMany(BOOKS, {} as any), /needs to know the ids/);
  await assert.rejects(books.put('1', { ...BOOKS[0]!, year: 'x' as any }), (e: any) => e instanceof SpeirError && e.status === 400 && /PUT/.test(e.message));
  await assert.rejects(books.query({ query: { percolate: {} } }), SpeirError);
  await assert.rejects(books.query({ profile: true }), UnsupportedError);
  await assert.rejects(books.query({ query: { multi_match: { query: 'wizrd ear', fields: ['title'], type: 'bool_prefix', fuzziness: 'AUTO' } } }), UnsupportedError);
  assert.throws(() => speir.index('x', { a: {} } as any), /needs a type/);
  assert.throws(() => new Speir('localhost:9200'), TypeError);
});

describe('the index', () => {
  test('is made on first use, with the declared fields only', async () => {
    const fresh = speir.index<{ a: string; b?: string }>(`fresh-${n++}`, { a: 'keyword' });
    assert.equal(await fresh.exists(), false);
    assert.equal((await fresh.search()).total, 0);
    await fresh.put('1', { a: 'x', b: 'kept' }, { refresh: true });
    assert.deepEqual(await fresh.get('1'), { a: 'x', b: 'kept' });
    const mapping = await speir.request('GET', `/${fresh.name}/_mapping`);
    assert.deepEqual(mapping[fresh.name].mappings, { dynamic: 'false', properties: { a: { type: 'keyword' } } });
  });

  test('gets new fields added, and says so when a type was changed', async () => {
    const name = `grow-${n++}`;
    await speir.index(name, { a: 'keyword' }).put('1', { a: 'x', b: 2 });
    const later = speir.index(name, { a: 'keyword', b: 'integer' });
    await later.put('2', { a: 'y', b: 3 }, { refresh: true });
    assert.deepEqual(ids(await later.search({ where: { b: { gte: 0 } } })), ['2']);
    const changed = speir.index(name, { a: 'integer' });
    await assert.rejects(changed.count(), /cannot be changed from type \[keyword\] to \[integer\]/);
    await changed.clear();
    assert.equal(await changed.count(), 0);
  });

  test('is made only once when many requests start together', async () => {
    const fresh = speir.index(`race-${n++}`, { a: 'keyword' }), other = speir.index(fresh.name, { a: 'keyword' });
    await Promise.all(Array.from({ length: 20 }, (_, i) => (i % 2 ? fresh : other).put(i, { a: 'x' })));
    await fresh.refresh();
    assert.equal(await fresh.count({ where: { a: 'x' } }), 20);
  });

  test('is checked once however often you ask for it, and dropping it is noticed everywhere', async () => {
    const seen: string[] = [];
    const client = new Speir(server.address, { onRequest: (r) => seen.push(r.method) });
    const get = () => client.index(`shared-${n}`, { a: 'keyword' });
    const kept = get();
    for (let i = 0; i < 5; i++) await get().put(i, { a: 'x' });
    assert.deepEqual(seen, ['HEAD', 'PUT', 'PUT', 'PUT', 'PUT', 'PUT', 'PUT']);
    await get().drop();
    await kept.put(1, { a: 'Two Words' }, { refresh: true });
    assert.equal(await kept.count({ where: { a: 'Two Words' } }), 1); // still a keyword, not a guessed text field
  });

  test('comes back after something else deleted it', async () => {
    await speir.request('DELETE', `/${books.name}`);
    assert.equal(await books.count({ where: { genre: 'Fantasy' } }), 0);
    await books.putMany(BOOKS, { id: 'id', refresh: true });
    assert.equal(await books.count({ where: { genre: 'Fantasy' } }), 3);
    await books.drop();
    await books.drop();
    assert.equal(await books.exists(), false);
  });

  test('works without declared fields', async () => {
    const loose = speir.index(`loose-${n++}`);
    await assert.rejects(loose.search(), NotFoundError);
    await assert.rejects(loose.get('1'), NotFoundError);
    await loose.put('1', { name: 'Steel Kettle', price: 30 }, { refresh: true });
    assert.equal((await loose.search({ text: 'ketle', fields: ['name'], where: { price: { lt: 50 }, 'name.keyword': 'Steel Kettle' } })).records[0]!.name, 'Steel Kettle');
    await assert.rejects(loose.search({ text: 'kettle' }), /which fields/);
    await assert.rejects(loose.clear(), TypeError);
    assert.ok((await speir.indexes()).some((i) => i.name === loose.name && i.records === 1 && i.bytes > 0));
  });

  test('takes your own analyzer', async () => {
    const plural = speir.index<{ name: string }>(`plural-${n++}`, { name: { type: 'text', analyzer: 'mine' } }, { settings: { analysis: { analyzer: { mine: { type: 'custom', tokenizer: 'standard', filter: ['lowercase', 'porter_stem'] } } } } });
    await plural.put('1', { name: 'Kettles' }, { refresh: true });
    assert.equal((await plural.search({ text: 'kettle', typos: false })).total, 1);
  });

  test('takes synonyms', async () => {
    const products = speir.index<{ title: string }>(`synonyms-${n++}`, { title: { type: 'text', search_analyzer: 'synonyms' } }, {
      settings: { analysis: {
        filter: { words: { type: 'synonym_graph', synonyms: ['tv, television', 'ny, new york'] } },
        analyzer: { synonyms: { tokenizer: 'standard', filter: ['lowercase', 'words'] } },
      } },
    });
    await products.putMany([{ title: 'A television in New York' }, { title: 'A new lamp from York' }], { id: 'title', refresh: true });
    for (const [text, total] of [['tv', 1], ['telly', 0], ['ny', 1], ['TV ny', 1]] as const) assert.equal((await products.search({ text })).total, total, text);
  });
});

describe('the connection', () => {
  test('password', async () => {
    const locked = await new Server({ SPEIR_PASSWORD: 'pä:ss/word' }).start();
    try {
      await assert.rejects(new Speir(locked.address).indexes(), (e: any) => e.status === 401);
      await assert.rejects(new Speir(locked.address).ready(), (e: any) => e.status === 401);
      const ok = new Speir(locked.address, { password: 'pä:ss/word' });
      assert.deepEqual(await ok.indexes(), []);
      assert.deepEqual(await new Speir(locked.address.replace('//', `//elastic:${encodeURIComponent('pä:ss/word')}@`)).indexes(), []);
      assert.doesNotMatch(inspect(ok, { depth: 9, showHidden: true }) + inspect(ok.index('x'), { depth: 9, showHidden: true }), /Basic|word/);
      await locked.stop();
      const e = await new Speir(locked.address, { password: 'pä:ss/word', retries: 0 }).indexes().catch((e) => e);
      assert.ok(e instanceof ConnectionError);
      assert.doesNotMatch(inspect(e, { depth: 9 }), /Basic|ss\/word/);
    } finally { await locked.end(); }
  });

  test('waits for a server that is starting, and rides out a restart', async () => {
    const slow = new Server();
    slow.port = await freePort();
    try {
      const client = new Speir(slow.address);
      await assert.rejects(new Speir(slow.address, { retries: 0 }).ready({ timeout: 300 }), /Is it running/);
      setTimeout(() => slow.launch(), 500);
      await client.ready();
      const things = client.index<{ n: number }>('things', { n: 'integer' });
      await things.put(0, { n: 0 });
      await slow.stop();
      setTimeout(() => slow.launch(), 300);
      await Promise.all([things.put(1, { n: 1 }), things.add({ n: 2 }), things.insert('i', { n: 3 })]);
      await things.refresh();
      assert.equal(await things.count(), 4);
    } finally { await slow.end(); }
  });

  test('retries what is safe to repeat, and nothing else', async () => {
    let calls = 0;
    const flaky = createServer((req, res) => { calls++; req.resume(); if (calls === 1) req.socket.destroy(); else res.setHeader('content-type', 'application/json').end('{"count":1,"_id":"1"}'); }).listen(0, '127.0.0.1');
    await new Promise((r) => flaky.once('listening', r));
    try {
      const thing = new Speir(`http://127.0.0.1:${(flaky.address() as any).port}`).index('t');
      assert.equal(await thing.count(), 1);
      assert.equal(calls, 2);
      calls = 0;
      await assert.rejects(thing.insert('1', {}), ConnectionError);
      assert.equal(calls, 1);
    } finally { flaky.closeAllConnections(); flaky.close(); }
  });

  test('says what is wrong with an answer', async () => {
    const odd = createServer((req, res) => { if (req.url === '/slow/_count') return; res.statusCode = 302; res.setHeader('location', '/login'); res.end('<html>'); }).listen(0, '127.0.0.1');
    await new Promise((r) => odd.once('listening', r));
    try {
      const at = new Speir(`http://127.0.0.1:${(odd.address() as any).port}`, { timeout: 200 });
      await assert.rejects(at.indexes(), /status 302 .* Is that Speir\?/);
      await assert.rejects(at.index('slow').count(), /no answer within 0.2 seconds/);
    } finally { odd.closeAllConnections(); odd.close(); }
  });

  test('thousands at once', async () => {
    const pages = await Promise.all(Array.from({ length: 2000 }, (_, i) => books.search({ text: i % 2 ? 'darkness' : 'piranesi' })));
    assert.equal(pages.reduce((n, p) => n + p.total, 0), 3000);
  });

  test('onRequest sees every request', async () => {
    const seen: RequestInfo[] = [];
    const watched = new Speir(server.address, { onRequest: (r) => seen.push(r) }).index(books.name);
    await watched.count({ where: { genre: 'Fantasy' } });
    assert.deepEqual([seen.length, seen[0]!.method, seen[0]!.path, seen[0]!.status], [1, 'POST', `/${books.name}/_count`, 200]);
    assert.match(seen[0]!.body!, /Fantasy/);
    assert.ok(seen[0]!.ms > 0);
  });
});

describe('API keys', () => {
  const locked = new Server({ SPEIR_PASSWORD: 'secret' });
  let owner: Speir;
  let shelf: Index<Book>;
  const refused = (e: any) => e instanceof SpeirError && e.status === 403;
  before(async () => {
    owner = new Speir((await locked.start()).address, { password: 'secret' });
    shelf = owner.index<Book>('shelf', FIELDS);
    await shelf.putMany(BOOKS, { id: 'id', refresh: true });
  });
  after(() => locked.end());
  const as = (apiKey: string) => new Speir(locked.address, { apiKey });

  test('a key with a condition finds only those records, in every kind of request', async () => {
    const { key } = await shelf.createKey({ name: 'fantasy', where: { genre: 'Fantasy' } });
    const mine = as(key).index<Book>('shelf', FIELDS);
    assert.equal(await mine.count(), 3);
    assert.deepEqual(ids(await mine.search({ text: 'darkness' })), []);
    const page = await mine.search({ counts: ['genre'] });
    assert.deepEqual([page.total, page.counts.genre], [3, [{ value: 'Fantasy', count: 3 }]]);
    assert.deepEqual([await mine.get('1'), await mine.has('1'), (await mine.get('2'))!.title], [undefined, false, 'A Wizard of Earthsea']);
    assert.deepEqual((await mine.getMany(['1', '2'])).map((b) => b?.id), [undefined, '2']);
    const all = [];
    for await (const { id } of mine.all()) all.push(id);
    assert.deepEqual(all.sort(), ['2', '5', '6']);
    assert.deepEqual((await mine.queryMany([{ query: { match_all: {} } }]))[0]!.total, 3);
    for (const write of [() => mine.put('2', BOOKS[1]!), () => mine.insert('9', BOOKS[1]!), () => mine.update('2', { year: 1 }), () => mine.delete('1'), () => mine.drop(), () => mine.createKey({ name: 'more' })]) await assert.rejects(write, refused);
    await assert.rejects(mine.putMany(BOOKS, { id: 'id' }), (e: any) => e instanceof BulkError ? e.failed.every((f) => refused(f.error)) : refused(e));
    assert.equal(await shelf.count(), 6);
  });

  test('a key that writes, and one for everything in the index', async () => {
    const writer = as((await shelf.createKey({ name: 'importer', can: 'write' })).key).index<Book>('shelf', FIELDS);
    await writer.put('w', { ...BOOKS[0]!, id: 'w' }, { refresh: true });
    assert.deepEqual([await writer.count(), await writer.delete('w', { refresh: true })], [7, true]);
    await assert.rejects(writer.drop(), refused);
    const reader = as((await shelf.createKey({ name: 'reader' })).key);
    assert.equal(await reader.index<Book>('shelf', FIELDS).count(), 6);
    await assert.rejects(reader.index('other').count(), refused);
    await assert.rejects(reader.index<Book>('shelf', { ...FIELDS, id: 'keyword' }).count(), /no field "id".*with the password first/);
    await assert.rejects(reader.index<Book>('shelf', { ...FIELDS, year: 'keyword' }).count(), /no field "year" of the type/);
  });

  test('keys are listed, end, and can be deleted', async () => {
    const { id, key } = await shelf.createKey({ name: 'guest', expires: '1d' });
    const guest = (await owner.keys()).find((k) => k.id === id)!;
    assert.equal(guest.name, 'guest');
    assert.equal(Math.round((guest.expires!.getTime() - guest.created.getTime()) / 1000), 86_400);
    assert.equal(await as(key).index('shelf').count(), 6);
    assert.deepEqual([await owner.deleteKey(id), await owner.deleteKey(id)], [true, false]);
    await assert.rejects(as(key).index('shelf').count(), (e: any) => e.status === 401);
    const brief = await shelf.createKey({ name: 'brief', expires: '1s' });
    await new Promise((r) => setTimeout(r, 1100));
    await assert.rejects(as(brief.key).index('shelf').count(), (e: any) => e.status === 401);
  });

  test('mistakes that would make a key see too much are errors', async () => {
    const wrong = (options: any, says: RegExp) => assert.rejects(shelf.createKey({ name: 'k', ...options }), says);
    await wrong({ where: undefined }, /where has no condition/);
    await wrong({ where: {} }, /where has no condition/);
    await wrong({ filter: [] }, /filter has no condition/);
    await wrong({ where: { genre: undefined } }, /undefined/);
    await wrong({ where: { gnere: 'x' } }, /no field "gnere"/);
    await wrong({ where: { title: 'Heart of Darkness' } }, /text field/);
    await wrong({ were: { genre: 'x' } }, /no option "were"/);
    await wrong({ where: { genre: 'x' }, can: 'write' }, /can't write/);
    await wrong({ can: 'all' }, /"read" or "write"/);
    await wrong({ filter: [{ mach: {} }] }, /mach/);
    await wrong({ expires: 'soon' }, /expiration/);
    assert.throws(() => new Speir('http://x', { apiKey: undefined }), /apiKey is empty/);
    assert.throws(() => new Speir('http://x', { apiKey: 'a', password: 'b' }), /not both/);
    assert.equal((await owner.keys()).some((k) => k.name === 'k'), false);
  });
});

describe('processors', () => {
  const seen: string[] = [];
  const shout = processor(async (sent: { data: string }, { id, index, pipeline }) => {
    seen.push(`${pipeline} ${index}/${id}`);
    if (sent.data === 'bad') throw new Error('that is not a letter');
    return { title: sent.data.toUpperCase() };
  });
  let working: Server;
  let letters: Index<{ title: string }, { data: string }>;
  before(async () => {
    const port = await freePort();
    shout.listen(port, '127.0.0.1');
    working = await new Server({ SPEIR_PROCESSORS: `shout=http://127.0.0.1:${port}/` }).start();
    letters = new Speir(working.address).index<{ title: string }, { data: string }>('letters', { title: 'text' }, { pipeline: 'shout' });
  });
  after(async () => { shout.close(); await working.end(); });

  test('make the record that is saved', async () => {
    await letters.put('1', { data: 'hello there' }, { refresh: true });
    await letters.insert('2', { data: 'good bye' });
    const id = await letters.add({ data: 'x' });
    assert.deepEqual([await letters.get('1'), await letters.get('2'), await letters.get(id)], [{ title: 'HELLO THERE' }, { title: 'GOOD BYE' }, { title: 'X' }]);
    assert.deepEqual(seen.slice(0, 2), ['shout letters/1', 'shout letters/2']);
    assert.equal((await letters.search({ text: 'hello' })).total, 1);
    await letters.update('1', { title: 'as sent' });
    assert.equal((await letters.get('1'))!.title, 'as sent');
    assert.equal(await letters.deleteMany(['1', '2', id]), 3);
  });

  test('a record they refuse isn\'t saved, and the others are', async () => {
    await assert.rejects(letters.put('b', { data: 'bad' }), (e: any) => e instanceof SpeirError && e.status === 400 && /that is not a letter/.test(e.reason));
    const many = Array.from({ length: 250 }, (_, i) => ({ data: i === 7 ? 'bad' : `n${i}` }));
    await assert.rejects(letters.putMany(many, { id: (m) => many.indexOf(m as any), refresh: true }), (e: any) => e instanceof BulkError && e.saved === 249 && e.failed[0]!.id === '7' && /not a letter/.test(e.message));
    assert.deepEqual([await letters.has('b'), await letters.has('7'), await letters.count()], [false, false, 249]);
    const nobody = new Speir(working.address).index('letters', undefined, { pipeline: 'nope' });
    await assert.rejects(nobody.put('1', {}), /\[nope\] does not exist/);
  });

  test('answers a health check, and says what is wrong with a request', async () => {
    const at = `http://127.0.0.1:${(shout.address() as { port: number }).port}/`;
    assert.deepEqual(await (await fetch(at)).json(), { ok: true });
    const wrong = await fetch(at, { method: 'POST', body: '{' });
    assert.equal(wrong.status, 400);
    assert.match(await wrong.text(), /JSON/);
  });
});

describe('links', () => {
  const asked: { url: string; key: unknown; host: 'files' | 'other' }[] = [];
  let atOnce = 0;
  let mostAtOnce = 0;
  const serve = (host: 'files' | 'other') => createServer(async (request, response) => {
    const url = request.url!;
    asked.push({ url, key: request.headers.authorization, host });
    mostAtOnce = Math.max(mostAtOnce, ++atOnce);
    response.on('close', () => atOnce--);
    if (url.startsWith('/mail/to?')) return response.writeHead(302, { location: decodeURIComponent(url.slice(9)) }).end();
    if (url.startsWith('/mail/as?')) return response.writeHead(200, { 'content-disposition': decodeURIComponent(url.slice(9)) }).end();
    if (url === '/mail/loop') return response.writeHead(302, { location: '/mail/loop' }).end();
    if (url === '/mail/slow') return void response.write('…');
    if (url === '/mail/big') return response.end(Buffer.alloc(3000));
    if (url === '/mail/gone') return response.writeHead(404).end();
    if (url.startsWith('/mail/wait')) await new Promise((r) => setTimeout(r, 20));
    response.writeHead(200, { 'content-type': 'text/plain; charset=utf-8' }).end(`file ${url}`);
  });
  const [files, other] = [serve('files'), serve('other')];
  let at: string;
  let elsewhere: string;
  let open: ReturnType<typeof links>;
  before(async () => {
    const ports = [await freePort(), await freePort()] as const;
    files.listen(ports[0], '127.0.0.1');
    other.listen(ports[1], '127.0.0.1');
    [at, elsewhere] = [`http://127.0.0.1:${ports[0]}`, `http://127.0.0.1:${ports[1]}`];
    open = links({ [`${at}/mail`]: async () => ({ authorization: 'Bearer files' }), [`${elsewhere}/public/`]: {} }, { most: 2000, timeout: 300 });
  });
  after(() => { for (const s of [files, other]) { s.close(); s.closeAllConnections(); } });

  test('opens what is in the listed folders, with the headers of that folder only', async () => {
    const { data, type, name } = await open(`${at}/mail/a%20b.msg?v=1`);
    assert.deepEqual([data.toString(), type, name], ['file /mail/a%20b.msg?v=1', 'text/plain', 'a b.msg']);
    assert.equal(asked.at(-1)!.key, 'Bearer files');
    assert.equal((await open(`${at}/mail/to?${encodeURIComponent(`${elsewhere}/public/x`)}`)).data.toString(), 'file /public/x');
    assert.deepEqual(asked.at(-1), { url: '/public/x', key: undefined, host: 'other' });
    assert.equal((await open(`${at}/mail/to?${encodeURIComponent('../mail/y')}`)).data.toString(), 'file /mail/y');
  });

  test('gives the name that the server gives a file', async () => {
    for (const [header, name] of [['attachment; filename="a \\"b\\"; c.pdf"', 'a "b"; c.pdf'], ['attachment; filename=plan.pdf; size=3', 'plan.pdf'], ['attachment; filename="plan.pdf"; filename*=UTF-8\'\'pl%C3%A5n.pdf', 'plån.pdf'], ['inline', 'as'], ['attachment; filename="../../etc/passwd"', 'passwd'], ['attachment; filename*=UTF-8\'\'..%2F..%2Fx.pdf', 'x.pdf']] as const) {
      assert.equal((await open(`${at}/mail/as?${encodeURIComponent(header)}`)).name, name, header);
    }
  });

  test('refuses everything else, without asking for it', async () => {
    const before = asked.length;
    for (const link of [`${at}/`, `${at}/mailbox/x`, `${at}/mail/../secret`, `${at}/mail/%2e%2e/secret`, `${at}/mail/..%2fsecret`, `${at}/mail/..%5csecret`, `${elsewhere}/mail/x`, 'http://169.254.169.254/latest', at.replace('http', 'https') + '/mail/x', at.replace('//', '//me:pw@') + '/mail/x', 'file:///etc/passwd', 'x', '', undefined as any, { toString: () => `${at}/mail/x` } as any]) {
      await assert.rejects(open(link), /isn't in a folder this processor may open|isn't a link/, String(link));
    }
    assert.equal(asked.length, before);
    for (const to of [`${elsewhere}/secret`, `${at}/secret`, 'http://169.254.169.254/latest']) await assert.rejects(open(`${at}/mail/to?${encodeURIComponent(to)}`), /leads to .* isn't in a folder/, to);
    await assert.rejects(open(`${at}/mail/to?file:///etc/passwd`), /isn't a link/);
    assert.ok(asked.slice(before).every((a) => a.url.startsWith('/mail/to?')));
  });

  test('says what went wrong', async () => {
    await assert.rejects(open(`${at}/mail/gone`), /gone answered with status 404/);
    await assert.rejects(open(`${at}/mail/loop`), /more than 5 times/);
    await assert.rejects(open(`${at}/mail/slow`), /took too long/);
    await assert.rejects(open(`${at}/mail/big`), /more than 0.002 MB/);
    await assert.rejects(links({ 'http://127.0.0.1:1/': {} })('http://127.0.0.1:1/x'), /Can't open/);
    for (const folder of ['files.example.com', 'ftp://x/', 'https://me:pw@x/', 'https://x/?a']) assert.throws(() => links({ [folder]: {} }), /must be a folder/, folder);
  });

  test('opens a few at a time', async () => {
    mostAtOnce = 0;
    const all = await Promise.all(Array.from({ length: 40 }, (_, i) => open(`${at}/mail/wait${i}`)));
    assert.deepEqual([all.length, all[39]!.data.toString(), mostAtOnce <= 8], [40, 'file /mail/wait39', true]);
  });
});
