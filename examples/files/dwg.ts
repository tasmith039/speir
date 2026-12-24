// AutoCAD's own .dwg files. LibreDWG makes a DXF of them, which drawing.ts can read: https://www.gnu.org/software/libredwg
// It's a program of its own, with a license of its own (GPL), and it's optional: without it, you see the small picture
// that most of these files come with.
import { execFile } from 'node:child_process';
import { mkdtemp, readFile, rm, stat, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { Unreadable } from './workers.ts';

const { DWG2DXF = 'dwg2dxf' } = process.env;
const SECONDS = 30;
const LARGEST = 300_000_000;

/** One file after the other, so that many at once can't fill the memory. */
let turn: Promise<unknown> = Promise.resolve();
/** Nothing if LibreDWG isn't there. */
export function toDxf(file: Buffer): Promise<Buffer | undefined> {
  const dxf = turn.then(() => convert(file));
  turn = dxf.catch(() => {});
  return dxf;
}

async function convert(file: Buffer): Promise<Buffer | undefined> {
  const folder = await mkdtemp(join(tmpdir(), 'dwg-'));
  try {
    const [from, to] = [join(folder, 'it.dwg'), join(folder, 'it.dxf')];
    await writeFile(from, file);
    // The shell only sets how much memory it may use, on systems that can.
    const error = await new Promise<any>((done) => { execFile('/bin/sh', ['-c', 'ulimit -v 1500000 2>/dev/null; exec "$0" "$@"', DWG2DXF, '-v0', '-y', '-o', to, from], { timeout: SECONDS * 1000, killSignal: 'SIGKILL' }, done); });
    if (error?.code === 127 || error?.code === 126) return undefined;
    if (error?.killed) throw new Unreadable(`it takes more than ${SECONDS} seconds to read`);
    const size = (await stat(to).catch(() => undefined))?.size;
    // It reports small problems as failures too, so what counts is whether there is a drawing.
    if (!size) throw new Unreadable('LibreDWG can\'t read it', { cause: error });
    if (size > LARGEST) throw new Unreadable('it\'s too large when it\'s unpacked');
    return await readFile(to);
  } finally { await rm(folder, { recursive: true, force: true }); }
}
