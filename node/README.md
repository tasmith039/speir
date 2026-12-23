# microsearch for Node.js

Save records and search them with [microsearch](../README.md). Typed, no dependencies, Node.js 22 or newer.

```ts
import { Microsearch } from 'microsearch-client';

interface Book { id: string; title: string; author: string; genre: string; year: number; price: number }

const ms = new Microsearch('http://localhost:9200');
const books = ms.index<Book>('books', { title: 'text', author: 'text', genre: 'keyword', year: 'integer', price: 'double' });

await books.putMany([
  { id: 'lhd', title: 'The Left Hand of Darkness', author: 'Ursula K. Le Guin', genre: 'Science Fiction', year: 1969, price: 9.5 },
  { id: 'woe', title: 'A Wizard of Earthsea', author: 'Ursula K. Le Guin', genre: 'Fantasy', year: 1968, price: 8 },
  { id: 'hod', title: 'Heart of Darkness', author: 'Joseph Conrad', genre: 'Classics', year: 1899, price: 5 },
], { id: 'id', refresh: true });

const page = await books.search({ text: 'drakness le guin' });
console.log(page.total, page.records[0]?.title); // 1 The Left Hand of Darkness
```

There's no setup step. The index is made on first use, and fields you add to the list later are added to it.

## Install

It isn't on npm. (The package called `microsearch` there is somebody else's.) Make a file and install that:

```bash
cd tools/microsearch/node && npm install && npm pack
cd ~/my-app && npm install ~/Repos/workbench/tools/microsearch/node/microsearch-client-0.1.0.tgz
```

If your app is built somewhere else, such as in Docker, copy the `.tgz` into its repo first.

## Fields

List the fields you want to search, filter, sort or count by. The rest of a record is kept and comes back too.

| Type | For | |
| --- | --- | --- |
| `text` | words people search for | Can't be filtered, sorted or counted |
| `keyword` | whole values: ids, categories, tags | |
| `integer`, `long`, `double`, … | numbers | |
| `boolean`, `date` | | |

For both, index it twice: `title: { type: 'text', fields: { raw: 'keyword' } }`. Search `title` and sort by `title.raw`. A field can hold a list without saying so, and an object is `author: { properties: { name: 'text' } }`. To have "kettles" find "kettle": `{ type: 'text', analyzer: 'english' }`.

## Search

```ts
const results = await books.search({
  text: 'darkness',
  fields: ['title^3', 'author'],        // a title match counts three times. Without this: every text field
  where: { genre: ['Science Fiction', 'Classics'], price: { lte: 10 } },
  sort: '-year',                        // newest first. Without this: best match first
  counts: ['genre'],
  page: 1, size: 20,
});
results.total;                          // on all pages together
results.hits;                           // [{ id, score, record }]
results.records;                        // just the records
results.counts.genre;                   // [{ value: 'Classics', count: 1 }, …]
```

| Option | |
| --- | --- |
| `text` | A record needs every word, in any of the fields. `match: 'any'` needs only one |
| `typos` | On. `false` turns it off |
| `asYouType` | `true` treats the last word as unfinished |
| `where` | A value, a list (any of them), `null` (has no value), `{ gt, gte, lt, lte }`, or `{ not: … }`. Dates can be `'now-7d'` |
| `select` | Return only these fields |
| `counts` | The 10 most common values, or `{ genre: 50 }` for more. They ignore the condition on their own field, so a sidebar keeps showing the other choices |
| `filter`, `aggs` | More conditions and aggregations, written for Elasticsearch |

A mistake is an error, not a different answer: a misspelt field, a condition that is `undefined`, filtering on a `text` field.

```ts
await books.count({ where: { genre: 'Fantasy' } });
for await (const { id, record } of books.all({ where: { year: { lt: 1970 } } })) console.log(id, record.title); // any number of them
await books.query({ query: { match_phrase: { title: 'left hand' } } });  // written for Elasticsearch
books.body({ text: 'darkness' });                                        // what search() sends, to build on
```

## Save

```ts
await books.put('dis', { id: 'dis', title: 'The Dispossessed', author: 'Ursula K. Le Guin', genre: 'Science Fiction', year: 1974, price: 11 });
await books.update('dis', { price: 9 });      // changes only this
await books.get('dis');                       // undefined if it isn't there
await books.delete('dis');                    // whether it was there
await books.deleteWhere({ year: { lt: 1900 } });
```

- **Searches find a new record within a second.** Add `{ refresh: true }` to wait for it. `get` finds it at once.
- `insert` refuses to replace a record, `add` makes up an id, and `getMany`, `deleteMany` and `has` do what they say.
- `putMany` takes any number of records, also from a generator or a stream, and sends them 1,000 at a time. If the server refuses some, the rest are saved and you get a `BulkError` with the bad ones in `failed`.
- `clear()` empties the index and starts again with the fields you list now. Use it when a type changed, then save your records again.

## Connect

```ts
const secured = new Microsearch('http://search:9200', {
  password: process.env.SEARCH_PASSWORD,
  onRequest: ({ method, path, status, ms }) => console.log(method, path, status, ms),
});
await secured.ready(); // waits up to 30 seconds for a server that's still starting
```

If the server can't be reached, it tries again 3 times over 2 seconds, which covers a restart. It doesn't repeat an `insert` that may have arrived. Then you get a `ConnectionError`. Whatever the server refuses is a `MicrosearchError` with a `status` and a `reason`, or one of its kinds: `NotFoundError`, `ConflictError`, `UnsupportedError`.

`ms.request('GET', '/_cluster/health')` sends anything else. Coming from `@elastic/elasticsearch`? That works with microsearch too, so there's no need to change an app that uses it.

If something other than your app deletes the index while it runs, restart the app: a record saved right after that makes a new index with guessed types.

## Tests

```bash
cargo build --release           # in tools/microsearch: the tests run against a real server
npm install && npm test
```
