// Checked by `npm run typecheck`, never run: what TypeScript should accept and refuse.
import { Microsearch, type Page } from '../src/index.ts';

interface Book { title: string; genre: 'sf' | 'fantasy'; tags: string[]; year: number; price?: number | null; inStock: boolean; added: Date; author: { name: string; born: Date } }
type Same<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : false;
const same = <A, B>(_: Same<A, B>) => {};

export async function types(ms: Microsearch) {
  const books = ms.index<Book>('books', { title: 'text', genre: 'keyword', year: 'integer', author: { properties: { name: 'text' } } });
  // @ts-expect-error a field Book doesn't have
  ms.index<Book>('books', { titel: 'text' });
  // @ts-expect-error a type microsearch doesn't have
  ms.index<Book>('books', { title: 'string' });

  await books.search({ text: 'x', fields: ['title^3', 'author.name^1.5', 'genre'], where: { genre: ['sf', 'fantasy'], tags: 'a', year: { gte: 1960, not: [1970, null] }, price: null, added: { lt: 'now-1y', gte: new Date() }, 'author.name.raw': 'x' }, sort: ['-year', '_score', 'author.name'], filter: [{ exists: { field: 'x' } }] });
  // @ts-expect-error a misspelt field
  await books.search({ where: { gnere: 'sf' } });
  // @ts-expect-error a misspelt value
  await books.search({ where: { genre: 'scifi' } });
  // @ts-expect-error text for a number
  await books.count({ where: { inStock: 'yes' } });
  // @ts-expect-error a misspelt option
  await books.search({ wehre: {} });
  // @ts-expect-error a field to sort by that isn't there
  await books.search({ sort: '-nope' });
  // @ts-expect-error a record that isn't complete
  await books.put('1', { title: 'x' });
  await books.update('1', { title: 'x' });
  // @ts-expect-error the id has to come from somewhere
  await books.putMany([], {});

  const book = (await books.get('1'))!;
  same<typeof book.added, string>(true);
  same<typeof book.author.born, string>(true);
  same<typeof book.tags, string[]>(true);
  same<typeof book.price, number | null | undefined>(true);

  const page = await books.search({ counts: ['genre', 'author.name'], select: ['title', 'year'] });
  page.counts.genre[0]?.count.toFixed();
  page.counts['author.name'].length;
  page.records[0]?.title.trim();
  // @ts-expect-error not counted
  page.counts.year;
  // @ts-expect-error not selected
  page.records[0]?.genre;
  (await books.search({ counts: { genre: 50 } })).counts.genre.length;
  (await books.search()).records[0]?.author.name.trim();
  for await (const { id, record } of books.all({ select: ['title'] })) { id.trim(); record.title.trim(); }

  const loose = ms.index('loose', { a: 'keyword' });
  await loose.put(1, { a: 1, anything: { goes: true } });
  (await loose.search({ where: { b: 1, a: ['x'] }, select: ['a'] })).records[0]?.a.b.c;
  const kept: Page<any, any> = page;
  return kept;
}
