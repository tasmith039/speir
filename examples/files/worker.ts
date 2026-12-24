// Reads files away from the rest: see workers.ts.
import { parentPort } from 'node:worker_threads';
import { look, read } from './read.ts';

parentPort!.on('message', async ({ name, data, sheet }: { name: string; data: Uint8Array; sheet?: number }) => {
  const file = Buffer.from(data.buffer, data.byteOffset, data.byteLength);
  try { parentPort!.postMessage({ answer: sheet === undefined ? await read(name, file) : await look(name, file, sheet) }); } catch (e: any) {
    parentPort!.postMessage({ code: e?.officeIssue?.code, error: e instanceof Error ? e.message : String(e) });
  }
});
