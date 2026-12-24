// Everything that is text inside: notes, code, logs, tables, Markdown and web pages.
import iconv from 'iconv-lite';
import { Marked } from 'marked';
import Papa from 'papaparse';
import { sheets } from './grid.ts';
import type { Page } from './read.ts';
import { clean, words } from './safe.ts';

/** The text of a file, or nothing when it isn't text. */
export function decode(file: Buffer): string | undefined {
  if (file[0] === 0xff && file[1] === 0xfe) return iconv.decode(file, 'utf-16le');
  if (file[0] === 0xfe && file[1] === 0xff) return iconv.decode(file, 'utf-16be');
  let text;
  try { text = new TextDecoder('utf-8', { fatal: true }).decode(file); } catch { text = iconv.decode(file, 'windows-1252'); }
  return /[\x00-\x08\x0e-\x1a\x1c-\x1f]/.test(text) ? undefined : text;
}

export function readTable(text: string): Page {
  const { data } = Papa.parse<string[]>(text, { skipEmptyLines: true });
  return sheets([{ name: 'Table', cells: data.flatMap((row, r) => row.flatMap((text, column) => (text ? [{ row: r, column, text, number: /^\s*[-+]?[\d.,]*\d\s*%?\s*$/.test(text), bold: r === 0 }] : []))) }]);
}

/** Checkboxes are form fields, which `clean` takes out. */
const marked = new Marked({ renderer: { checkbox: ({ checked }) => (checked ? '☑ ' : '☐ ') } });

export function readMarkdown(text: string): Page {
  const html = clean(marked.parse(text, { async: false }));
  return { text: words(html), html };
}

export function readWebPage(file: Buffer): Page {
  const charset = /<meta[^>]+charset=["']?([\w-]+)/i.exec(file.toString('latin1', 0, 2048))?.[1];
  const original = charset && !/utf-?8/i.test(charset) && iconv.encodingExists(charset) ? iconv.decode(file, charset) : decode(file);
  if (original === undefined) throw new Error('It isn\'t a web page');
  const title = words(/<title[^>]*>([^<]*)<\/title>/i.exec(original)?.[1] ?? '');
  const html = clean(original);
  return { ...(title && { title }), text: words(html), html };
}

/** JSON on one line gets lines and spaces. Numbers stay exactly as they were, which `JSON.stringify(JSON.parse(…))` doesn't promise. */
export function readJson(text: string): Page {
  if (text.trim().includes('\n')) return { text };
  try { JSON.parse(text); } catch { return { text }; }
  let depth = 0;
  const line = () => `\n${'  '.repeat(Math.min(depth, 40))}`;
  return {
    text: text.replace(/"(?:[^"\\]|\\.)*"|\s+|\[\s*\]|\{\s*\}|[[\]{},:]/g, (part) => {
      if (/^\s/.test(part)) return '';
      if (part === '[' || part === '{') { depth++; return part + line(); }
      if (part === ']' || part === '}') { depth--; return line() + part; }
      return part === ',' ? part + line() : part === ':' ? ': ' : part;
    }),
  };
}
