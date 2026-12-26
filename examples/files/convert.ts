// LibreOffice makes a PDF of old Office files, and of new ones to see them as they look on paper. It runs in Gotenberg,
// a small server around it: https://gotenberg.dev. It's optional: without it, those files have no preview.
import { endingOf } from './kinds.ts';
import { Unreadable } from './workers.ts';

const { OFFICE } = process.env;
const TIME = 60_000;

/** Whether LibreOffice is there now. */
export const canConvert = async (): Promise<boolean> => !!OFFICE && fetch(new URL('/health', OFFICE), { signal: AbortSignal.timeout(2000) }).then((r) => (r.body?.cancel(), r.ok), () => false);

/** One file after the other: LibreOffice does it like that anyway, and this way waiting for the others isn't counted as its time. */
let turn: Promise<unknown> = Promise.resolve();
export function toPdf(name: string, file: Buffer, password?: string): Promise<Buffer> {
  const pdf = turn.then(() => convert(name, file, password));
  turn = pdf.catch(() => {});
  return pdf;
}

async function convert(name: string, file: Buffer, password?: string): Promise<Buffer> {
  const form = new FormData();
  // It only looks at the end of the name.
  form.set('files', new Blob([file as Uint8Array<ArrayBuffer>]), `file.${endingOf(name)}`);
  if (password !== undefined) form.set('password', password);
  const response = await fetch(new URL('/forms/libreoffice/convert', OFFICE), { method: 'POST', body: form, signal: AbortSignal.timeout(TIME) }).catch((e) => {
    throw new Unreadable(e.name === 'TimeoutError' ? 'LibreOffice needs more than a minute for it' : 'LibreOffice stopped while it was reading it', { cause: e });
  });
  if (!response.ok) {
    const why = await response.text();
    if (response.status === 400 && /password/.test(why)) throw Unreadable.locked(undefined, why);
    throw new Unreadable(response.status === 503 ? 'LibreOffice needs too long for it' : 'LibreOffice can\'t read it. It may be damaged', { cause: why });
  }
  return Buffer.from(await response.arrayBuffer());
}
