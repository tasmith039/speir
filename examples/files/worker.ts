// Reads files away from the rest: see workers.ts.
import { parentPort } from 'node:worker_threads';
import { read } from './read.ts';

parentPort!.on('message', async ({ name, data }: { name: string; data: Uint8Array }) => {
  try { parentPort!.postMessage({ preview: await read(name, Buffer.from(data.buffer, data.byteOffset, data.byteLength)) }); } catch (e: any) {
    parentPort!.postMessage({ code: e?.officeIssue?.code, error: e instanceof Error ? e.message : String(e) });
  }
});
