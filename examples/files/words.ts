// Makes the query for what somebody typed, with the settings of settings.ts.
import type { Query } from '../../node/src/index.ts';
import { type Place, PLACES, type Settings, Wrong } from './settings.ts';

/** How much more a file from today counts than one from long ago. After a year, half of that is left. */
const NEWER = { off: 0, little: 0.5, lot: 3 };
/** More would make one search as much work as hundreds. */
const OTHERS = 40;

const fieldsOf = (weights: Settings['weights']): string[] => Object.entries(weights).filter(([, weight]) => weight).flatMap(([place, weight]) => PLACES[place as Place].map((field, i) => `${field}^${weight / (i + 1)}`));

export function queryFor(text: string, settings: Settings): Query {
  const fields = fieldsOf(settings.weights);
  const typed = text.trim().split(/\s+/);
  // A word may be in any of the fields. zero_terms_query lets a piece without letters, like the & in "salt & pepper", ask for nothing.
  const word = (query: string, typos = settings.typos): Query => ({ multi_match: { query, fields, operator: 'and', ...(settings.match === 'all' && { zero_terms_query: 'all' }), ...(typos && { fuzziness: 'AUTO' }) } });
  const phrase = (query: string): Query => ({ multi_match: { query, fields, type: 'phrase' } });
  const unfinished = !/\s$/.test(text);
  const own = (i: number): Query => (unfinished && i === typed.length - 1 ? { bool: { should: [word(typed[i]!), { multi_match: { query: typed[i], fields, type: 'bool_prefix', operator: 'and' } }], minimum_should_match: 1 } } : word(typed[i]!));

  const plain = typed.map((w) => w.toLowerCase().replace(/^[^\p{L}\p{N}]+|[^\p{L}\p{N}]+$/gu, ''));
  let others = 0;
  const asked: Query[] = [];
  for (let i = 0; i < typed.length;) {
    // The longest one that starts here: "new york" before "new".
    let long = Math.min(5, typed.length - i);
    let found: string[] = [];
    for (; long; long--) {
      const here = plain.slice(i, i + long).join(' ');
      found = [...new Set(settings.synonyms.filter((line) => line.includes(here)).flat())].filter((w) => w !== here);
      if (found.length) break;
    }
    if (!found.length) { asked.push(own(i++)); continue; }
    if ((others += found.length) > OTHERS) throw new Wrong('There are too many synonyms for these words. Search for fewer at a time');
    const mine = Array.from({ length: long }, (_, k) => own(i + k));
    // Nobody typed the others, so there are no typos to forgive: "pin" would find "in" too.
    // The best of them counts, or a file with both words would come first only because of that.
    asked.push({ dis_max: { queries: [mine.length > 1 ? { bool: { must: mine } } : mine[0]!, ...found.map((w) => (w.includes(' ') ? phrase(w) : word(w, false)))] } });
    i += long;
  }
  const query: Query = { bool: settings.match === 'any' ? { should: asked, minimum_should_match: 1 } : { must: asked } };
  if (!NEWER[settings.newer]) return query;
  // Without a date, a file would count as one from today.
  return { function_score: { query, functions: [{ weight: 1 }, { filter: { exists: { field: 'date' } }, gauss: { date: { origin: 'now', scale: '365d', decay: 0.5 } }, weight: NEWER[settings.newer] }], score_mode: 'sum', boost_mode: 'multiply' } };
}
