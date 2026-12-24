// Word, PowerPoint and Excel files, the same from LibreOffice, e-books, and the words of a PDF.
import { strFromU8, strToU8, unzipSync, zipSync } from 'fflate';
import { type OfficeContentNode, type OfficeParserAST, parseOffice } from 'officeparser';
import { type Cell, sheets } from './grid.ts';
import { asPicture } from './pictures.ts';
import { clean, escape } from './safe.ts';
import type { Page } from './read.ts';

/** As much of a long document as the page shows, in characters. All of it is searched. */
const SHOWN = 1_000_000;
/** Pictures of one document, in characters of the page. */
const PICTURES = 12_000_000;
/** What may be in a file when it's unpacked, in bytes. The parser has the same limit. */
const UNPACKED = 512 << 20;

const open = (file: Buffer) => parseOffice(numbered(file), { extractAttachments: true, allowRemoteAssets: false, onWarning: () => {}, pdfParserConfig: { separateProcess: false } });

/**
 * The parser leaves out sheets and slides without a number in the name of their part. Programs made with Microsoft's own
 * library call the first one `sheet.xml`, and then it would be missing without a word.
 */
function numbered(file: Buffer): Buffer {
  if (file.toString('latin1', 0, 2) !== 'PK') return file;
  const names: string[] = [];
  try { unzipSync(file, { filter: ({ name }) => (names.push(name), false) }); } catch { return file; } // The parser says what's wrong.
  const wrong = names.flatMap((name) => /^(xl\/worksheets|ppt\/slides)\/([^/]+)\.xml$/.exec(name)?.[2] ?? []).filter((name) => !/^(sheet|slide)\d+$/.test(name));
  if (!wrong.length) return file;
  let size = 0;
  const parts = Object.entries(unzipSync(file, { filter: ({ originalSize }) => (size += originalSize) < UNPACKED }));
  if (size >= UNPACKED) return file;
  const better = (text: string) => wrong.reduce((t, name, i) => t.replaceAll(`/${name}.xml`, `/${name.startsWith('slide') ? 'slide' : 'sheet'}${9000 + i}.xml`), text);
  return Buffer.from(zipSync(Object.fromEntries(parts.map(([name, data]) => [better(name), /(\.rels|\[Content_Types\]\.xml)$/.test(name) ? strToU8(better(strFromU8(data))) : data])), { level: 0 }));
}

/** What the document says about itself. Many titles are what the program filled in, so they're searched but not trusted. */
function about(ast: OfficeParserAST): Partial<Page> {
  const { title, modified, created } = ast.metadata;
  const date = [modified, created].map((d) => new Date(d ?? NaN)).find((d) => !Number.isNaN(d.getTime()));
  return { ...(title?.trim() && { title: title.trim() }), ...(date && { date: date.toISOString() }) };
}

const textOf = async (ast: OfficeParserAST) => String((await ast.to('text', { includeImages: 'none', onWarning: () => {}, textConfig: { preserveLayout: false } })).value);

export async function readDocument(file: Buffer): Promise<Page> {
  const ast = await open(file);
  const [above, below] = [edge(ast.auxiliary?.headers), edge(ast.auxiliary?.footers)];
  const text = [above, await textOf(ast), below].filter(Boolean).join('\n');
  ast.content = lists(ast.content);
  const all = ast.content.length;
  let length = 0;
  ast.content = ast.content.filter((n) => length < SHOWN && (length += sizeOf(n), true));
  // Without the limit of 0, pictures would be in there as they are, and cameras make them very large.
  const { value } = await ast.to('html', { maxInlineImageBytes: 0, onWarning: () => {}, htmlConfig: { standalone: false } });

  const pictures = new Map<string, string>();
  let room = PICTURES;
  for (const a of ast.attachments) {
    if (a.type !== 'image' || pictures.has(a.name) || room <= 0) continue;
    const picture = await asPicture(Buffer.from(a.data, 'base64'), a.mimeType).catch(() => undefined); // Damaged, or of a kind only Windows can draw.
    if (!picture || picture.length > room) continue;
    room -= picture.length;
    pictures.set(a.name, picture);
  }
  return { ...about(ast), text, html: (above && `<header>${escape(above)}</header>`) + clean(String(value), (name) => pictures.get(name)) + (below && `<footer>${escape(below)}</footer>`), ...(ast.content.length < all && { note: 'Only the beginning is shown. All of it is searched' }) };
}

export async function readPdf(file: Buffer): Promise<Page> {
  const ast = await open(file);
  return { ...about(ast), text: await textOf(ast) };
}

export async function readWorkbook(file: Buffer): Promise<Page> {
  const ast = await open(file);
  const found = ast.content.flatMap((sheet) => {
    // What somebody hid in the workbook stays hidden here.
    if (sheet.type !== 'sheet' || sheet.metadata?.hidden) return [];
    const cells: Cell[] = [];
    const charts = (sheet.children ?? []).flatMap((c) => (c.type === 'chart' ? [ast.attachments.find((a) => a.name === (c.metadata as { attachmentName?: string }).attachmentName)?.chartData?.title ?? ''] : []));
    for (const row of sheet.children ?? []) {
      if (row.type === 'row' && row.metadata?.hidden) continue;
      for (const c of row.children ?? []) {
        if (c.type !== 'cell' || !c.metadata) continue;
        const m = c.metadata;
        // A formula without its result: the program that made the file didn't calculate it.
        const text = m.shownText ?? (short(c.text ?? '') || (m.formula ? `=${m.formula.replace(/^=/, '')}` : ''));
        const comment = c.comments?.map((c) => c.text).filter(Boolean).join('\n');
        if (text || comment) cells.push({ row: m.row, column: m.col, text, ...(comment && { comment }), rows: m.rowSpan, columns: m.colSpan, number: m.valueType === 'number', bold: c.children?.[0]?.formatting?.bold });
      }
    }
    return [{ name: sheet.metadata?.sheetName ?? 'Sheet', cells, charts }];
  });
  return { ...about(ast), ...sheets(found) };
}

/** Excel keeps 8.2 as 8.200000000000001, and shows 15 digits at most. */
const short = (text: string) => (/^-?\d+\.\d{13,}$/.test(text) ? String(Number(Number(text).toPrecision(15))) : text);

/** What's at the top or the bottom of every page, once. The first page, and left and right ones, can have their own. */
const edge = (parts: { text?: string }[] = []) => [...new Set(parts.map((p) => p.text?.trim()).filter(Boolean))].join('\n');

const sizeOf = (n: OfficeContentNode): number => (n.children?.length ? n.children.reduce((sum, c) => sum + sizeOf(c), 0) : (n.text?.length ?? 0)) + 1;

/** Word has two ways to make a list. The parser knows one, and gives the styles "List Bullet" and "List Number" as paragraphs. */
function lists(nodes: OfficeContentNode[]): OfficeContentNode[] {
  let number = 0;
  let before = '';
  return nodes.map((n) => {
    const style = n.type === 'paragraph' ? (n.metadata?.style ?? '') : '';
    const [, how, level = '1'] = /^List ?(Bullet|Number) ?([2-5])?$/i.exec(style) ?? [];
    number = style && style === before ? number + 1 : 0;
    before = style;
    if (!how) return n;
    return { ...n, type: 'list', metadata: { ...n.metadata, listType: /bullet/i.test(how) ? 'unordered' : 'ordered', indentation: Number(level) - 1, alignment: 'left', listId: style, itemIndex: number } } as OfficeContentNode;
  });
}
