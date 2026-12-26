// What's saved of a file, and which parts of it are searched.
import type { Field } from '../../node/src/index.ts';
import type { Upload } from './processor.ts';
import type { Preview } from './read.ts';

export type Saved = Preview & Upload & {
  file: string;
  name: string;
  ending: string;
  /** The id of the project it belongs to. */
  project?: string;
  /** The language of its text, such as `de`, if there's enough of it to tell. */
  language?: string;
  /** It's one of the records of demo-records.ts, which have no file. */
  made?: true;
};

/** The HTML isn't in this list, so it's kept but not searched. */
export const FIELDS = {
  file: 'text', name: 'text', title: 'text', text: 'text', kind: 'keyword', ending: 'keyword', project: 'keyword', language: 'keyword', date: 'date', size: 'long', people: 'keyword', locked: 'boolean', macros: 'boolean', made: 'boolean',
  from: { properties: { name: 'text', email: 'keyword' } },
  to: { properties: { name: 'text', email: 'keyword' } },
  attachments: { properties: { name: 'text' } },
} as const satisfies Partial<Record<keyof Saved, Field>>;

/** The index that everything is in. */
export const INDEX = process.env.INDEX || 'files-example';
