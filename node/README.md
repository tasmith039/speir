# Speir for Node.js

Save records and search them with [Speir](https://github.com/tasmith039/speir), a small search server. Typed, no dependencies, Node.js 22 or newer.

```ts
import { Speir } from '@sneakykiwi/speir';

interface Book { id: string; title: string; author: string; genre: string; year: number; price: number }

const speir = new Speir('http://localhost:9200');
const books = speir.index<Book>('books', { title: 'text', author: 'text', genre: 'keyword', year: 'integer', price: 'double' });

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

```bash
npm install @sneakykiwi/speir
docker run -d --name speir -p 127.0.0.1:9200:9200 -v speir:/data --memory 512m ghcr.io/tasmith039/speir    # the server
```

## Fields

List the fields you want to search, filter, sort or count by. The rest of a record is kept and comes back too.

| Type | For | |
| --- | --- | --- |
| `text` | words people search for | Can't be filtered, sorted or counted |
| `keyword` | whole values: ids, categories, tags | |
| `integer`, `long`, `double`, … | numbers | |
| `boolean`, `date` | | |

For both, index it twice: `title: { type: 'text', fields: { raw: 'keyword' } }`. Search `title` and sort by `title.raw`. A field can hold a list without saying so, and an object is `author: { properties: { name: 'text' } }`. To have "kettles" find "kettle": `{ type: 'text', analyzer: 'english' }`, and there's one for each of 35 languages.

To have "tv" find "television", make an analyzer with synonyms:

```ts
const products = speir.index('products', { title: { type: 'text', search_analyzer: 'synonyms' } }, {
  settings: { analysis: {
    filter: { words: { type: 'synonym_graph', synonyms: ['tv, television', 'ny, new york'] } },
    analyzer: { synonyms: { tokenizer: 'standard', filter: ['lowercase', 'words'] } },
  } },
});
```

`search` looks up each word on its own. So "ny" finds "New York", but "new york" doesn't find "NY". For that, use `products.query({ query: { match: { title: text } } })`.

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

## Show people only their own records

Start the server with a password, and make a key for each person or group. Whoever uses the key finds only the records that fit `where`. In searches, counts, `get` and everything else, the others don't exist.

```ts
const { id, key } = await books.createKey({ name: 'Ann', where: { team: ['sales', 'support'] }, expires: '12h' });

const forAnn = new Speir('http://localhost:9200', { apiKey: key }).index<Book>('books', fields);
await forAnn.search({ text: 'darkness' });   // only what sales and support may see

await speir.keys();                          // [{ id, name, created, expires }, …]
await speir.deleteKey(id);                   // stops working at once
```

- A key only reads, unless you add `can: 'write'`. One that writes can't have a `where`: it would find out about hidden records by overwriting them. Save records with another key or the password.
- `where` is checked against your fields, and an empty or undefined one is an error, so a mistake can't make a key that finds everything.
- Store `key` as you would a password. The server keeps only a hash of it.
- The condition is part of the key. When Ann changes teams, make a new key and delete the old one. When a record changes teams, its new team sees it from then on.

For keys that cover several indexes, send Elasticsearch's own request: `speir.request('POST', '/_security/api_key', { … })`.

## Turn files into records

A processor is a small program that gets what you save and answers with the record to keep. For example, it can turn an Outlook file into its text and HTML. You write the function, and this makes a web server of it:

```ts
import { processor } from '@sneakykiwi/speir/processor';

processor(async ({ data, ...rest }: { data: string }) => {
  const mail = await readMessage(Buffer.from(data, 'base64'));
  return { ...rest, subject: mail.subject, text: mail.text, html: mail.html };
}).listen(8080);
```

Tell Speir where it is with `SPEIR_PROCESSORS=outlook=http://localhost:8080/`, and name it in the index. The second type is what you save, when that's something else than what you find:

```ts
const mails = speir.index<Mail, { data: string }>('mails', { subject: 'text', text: 'text' }, { pipeline: 'outlook' });
await mails.put('1', { data: file.toString('base64') });
(await mails.get('1'))?.html;
```

If the function throws, the record isn't saved, and `put` fails with the message of that error. `update` saves what you give it without using the processor. [examples/files](https://github.com/tasmith039/speir/tree/main/examples/files) is a complete one for files of every kind, with a page to search and read them.

**Links.** If the file is somewhere else, save a link to it and let the processor open it. `links` opens only what's in the folders you list, also after a redirect, and sends each folder its own headers:

```ts
import { links, processor } from '@sneakykiwi/speir/processor';

const open = links({ 'https://files.example.com/mail/': async () => ({ authorization: `Bearer ${await token()}` }) });
processor(async ({ link }: { link: string }) => ({ link, ...await readMessage((await open(link)).data) })).listen(8080);
```

You get `data`, and the `name` and `type` that the server gives it. It opens 8 files at a time, up to 50 MB and 30 seconds each. `links(folders, { most, timeout })` changes that. If a batch of slow links takes over a minute, use `putMany(…, { batch: 100 })` or raise `SPEIR_PROCESSOR_TIMEOUT`.

## Connect

```ts
const secured = new Speir('http://search:9200', {
  password: process.env.SEARCH_PASSWORD, // or an apiKey
  onRequest: ({ method, path, status, ms }) => console.log(method, path, status, ms),
});
await secured.ready(); // waits up to 30 seconds for a server that's still starting
```

If the server can't be reached, it tries again 3 times over 2 seconds, which covers a restart. It doesn't repeat an `insert` that may have arrived. Then you get a `ConnectionError`. Whatever the server refuses is a `SpeirError` with a `status` and a `reason`, or one of its kinds: `NotFoundError`, `ConflictError`, `UnsupportedError`.

`speir.request('GET', '/_cluster/health')` sends anything else. Coming from `@elastic/elasticsearch`? That works with Speir too, so there's no need to change an app that uses it.

If something other than your app deletes the index while it runs, restart the app: a record saved right after that makes a new index with guessed types.

## Tests

```bash
(cd .. && cargo build --release)    # the tests run against a real server
npm install && npm test
```
