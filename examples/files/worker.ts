// Reads files away from the rest: see workers.ts.
import { parentPort } from 'node:worker_threads';
import { openOffice } from './locked.ts';
import { look, read } from './read.ts';

parentPort!.on('message', async ({ what, name, data, sheet, password }: { what: 'read' | 'look' | 'open'; name: string; data: Uint8Array; sheet?: number; password?: string }) => {
  const file = Buffer.from(data.buffer, data.byteOffset, data.byteLength);
  try { parentPort!.postMessage({ answer: what === 'read' ? await read(name, file) : what === 'look' ? await look(name, file, sheet) : openOffice(file, password) }); } catch (e: any) {
    parentPort!.postMessage({ code: e?.officeIssue?.code ?? e?.code, error: e instanceof Error ? e.message : String(e) });
  }
});
