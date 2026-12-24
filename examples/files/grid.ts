// A page with the sheets of a workbook, or one table.
import { escape } from './safe.ts';

export interface Cell { row: number; column: number; text: string; rows?: number; columns?: number; number?: boolean; bold?: boolean; comment?: string }
export interface Sheet { name: string; cells: Cell[]; /** Their titles. */ charts?: string[] }

/** What the page shows of one sheet, and of all of them. Everything is searched. */
const ROWS = 1000;
const COLUMNS = 100;
const PLACES = 150_000;
export const TABS = 50;

/** The tabs are links to a place on the page, and the style of the page shows the sheet you're at, so there's no script in it. */
export function sheets(all: Sheet[]): { text: string; html: string; note?: string } {
  let room = PLACES;
  let cut = all.length > TABS;
  const shown = all.slice(0, TABS).map(({ name, cells, charts = [] }, i) => {
    let [last, right, down, across] = [0, 0, 0, 0]; // With and without the room that merged cells take.
    for (const c of cells) [last, right, down, across] = [Math.max(last, c.row + 1), Math.max(right, c.column + 1), Math.max(down, c.row + (c.rows ?? 1)), Math.max(across, c.column + (c.columns ?? 1))];
    const width = Math.min(across, COLUMNS);
    const height = Math.min(down, ROWS, Math.floor(room / (width || 1)));
    if (width < right || height < last) cut = true;
    room -= width * height;
    const places = new Map(cells.filter((c) => c.row < height && c.column < width).map((c) => [c.row * COLUMNS + c.column, c]));
    const covered = new Set<number>(); // By a merged cell above or to the left.
    let table = `<tr><th></th>${Array.from({ length: width }, (_, c) => `<th>${letters(c)}</th>`).join('')}</tr>`;
    for (let r = 0; r < height; r++) {
      table += `<tr><th>${r + 1}</th>`;
      for (let c = 0; c < width; c++) {
        if (covered.has(r * COLUMNS + c)) continue;
        const cell = places.get(r * COLUMNS + c);
        const [down, across] = [Math.min(cell?.rows ?? 1, height - r), Math.min(cell?.columns ?? 1, width - c)];
        if (down > 1 || across > 1) for (let y = r; y < r + down; y++) for (let x = c; x < c + across; x++) covered.add(y * COLUMNS + x);
        const kind = [cell?.number && 'n', cell?.bold && 'b', cell?.comment && 'c'].filter(Boolean).join(' ');
        table += `<td${kind && ` class="${kind}"`}${cell?.comment ? ` title="${escape(cell.comment)}"` : ''}${down > 1 ? ` rowspan="${down}"` : ''}${across > 1 ? ` colspan="${across}"` : ''}>${escape(cell?.text ?? '')}</td>`;
      }
      table += '</tr>';
    }
    return { name: escape(name), html: `<section class="sheet" id="sheet${i + 1}">${width ? `<table class="grid">${table}</table>` : charts.length ? '' : '<p>This sheet is empty</p>'}${charts.map((c) => `<p>Chart${c && `: ${escape(c)}`}</p>`).join('')}</section>` };
  });
  const tabs = shown.length > 1 ? `<nav class="tabs">${shown.map((s, i) => `<a href="#sheet${i + 1}">${s.name}</a>`).join('')}</nav>` : '';
  return {
    text: all.map(({ name, cells, charts = [] }) => {
      let text = all.length > 1 ? `${name}\n` : '';
      let row = cells[0]?.row;
      let first = true;
      for (const c of cells) { text += `${first ? '' : c.row === row ? '\t' : '\n'}${c.text}${c.comment ? ` ${c.comment}` : ''}`; row = c.row; first = false; }
      return [text, ...charts].filter(Boolean).join('\n');
    }).join('\n\n'),
    html: tabs + shown.map((s) => s.html).join(''),
    ...(cut && { note: 'Only the beginning is shown. All of it is searched' }),
  };
}

/** 0 is A, 26 is AA. */
function letters(column: number): string {
  let name = '';
  for (let n = column + 1; n > 0; n = Math.floor((n - 1) / 26)) name = String.fromCharCode(65 + ((n - 1) % 26)) + name;
  return name;
}
