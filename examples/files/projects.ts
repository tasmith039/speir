// The projects that files belong to. The id of one is in the address of its page, such as /?project=P-1002, and in
// `project` of each of its files. What it's called and who it's for is kept once, in a small index of its own.
import { type Speir, SpeirError } from '../../node/src/index.ts';
import { INDEX } from './record.ts';

export interface Project {
  name: string;
  /** Who it's for. */
  client?: string;
  city?: string;
  /** Such as `Under way`. */
  status?: string;
  /** Who runs it. */
  lead?: string;
}
export type Known = Project & { id: string };

export const isProject = (id: string) => /^[\p{L}\p{N}][\p{L}\p{N}._-]{0,49}$/u.test(id);

/** `id` is there twice: as the id of the record, and to search. */
export const projectsOf = (speir: Speir) => speir.index<Known>(`${INDEX}-projects`, { id: 'text', name: 'text', client: 'text', city: 'text', lead: 'text', status: 'keyword' });
export const saveProjects = (speir: Speir, all: Iterable<Known>) => projectsOf(speir).putMany(all, { id: 'id', refresh: true });

/** With a key that only sees files, projects have an id but no name. */
const orNone = (e: unknown) => { if (e instanceof SpeirError && e.type === 'security_exception') return []; throw e; };

/** What's known about these. */
export async function named(speir: Speir, ids: Iterable<string>): Promise<Record<string, Project>> {
  const all = [...new Set(ids)];
  if (!all.length) return {};
  const found = await projectsOf(speir).getMany(all).catch(orNone);
  return Object.fromEntries(found.flatMap((p) => (p ? [[p.id, p]] : [])));
}

/** The projects that somebody may be looking for, by their number, name, client, city, or who runs them. */
export async function projectsLike(speir: Speir, text: string): Promise<Known[]> {
  const fields = ['id^4', 'name^3', 'client^2', 'lead', 'city'];
  const query = { multi_match: { query: text, fields, type: 'cross_fields', operator: 'and' } };
  const unfinished = { multi_match: { query: text, fields, type: 'bool_prefix', operator: 'and' } };
  const { records } = await projectsOf(speir).query({ query: { bool: { should: [query, unfinished], minimum_should_match: 1 } }, size: 3 }).catch((e) => ({ records: orNone(e) as Known[] }));
  return records;
}
