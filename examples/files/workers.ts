// A file can be made to keep a program busy for hours, or to fill its memory. So files are read in threads that can be
// stopped, and one bad file costs only its own preview.
import { Worker } from 'node:worker_threads';
import type { Opened } from './locked.ts';
import type { Preview } from './read.ts';

const { WORKERS = '2', SECONDS = '30' } = process.env;
const MEMORY = 768; // MB
/** They hold 200 MB between them, so they stop when there's nothing to read. */
const IDLE = 60_000;

/** Why there's no preview, in words for whoever looks at the file. */
export class Unreadable extends Error {
  /** It takes a password, or another one. */
  locked = false;
  static locked(why = 'it\'s protected with a password', cause?: unknown) { return Object.assign(new Unreadable(why, { cause }), { locked: true }); }
}

interface Job { what: 'read' | 'look' | 'open'; name: string; data: Buffer; sheet?: number; password?: string; done: (answer: any) => void; fail: (e: Error) => void }
const jobs: Job[] = [];
const free: Reader[] = [];
let readers = 0;

/** Reads a file, or throws `Unreadable`. */
export const readInWorker = (name: string, data: Buffer): Promise<Preview> => give({ what: 'read', name, data });
/** Takes the password off an Office file. */
export const openInWorker = async (name: string, data: Buffer, password?: string): Promise<Opened> => {
  const opened = await give({ what: 'open', name, data, password });
  return { ...opened, ...(opened.data && { data: Buffer.from(opened.data) }) };
};
/** What the page shows of a drawing or a 3D file. */
export const lookInWorker = async (name: string, data: Buffer, sheet: number): Promise<Buffer> => Buffer.from(await give({ what: 'look', name, data, sheet }));

const give = (job: Omit<Job, 'done' | 'fail'>) => new Promise<any>((done, fail) => {
  jobs.push({ ...job, done, fail });
  next();
});

function next() {
  while (jobs.length && (free.length || readers < Number(WORKERS))) (free.pop() ?? new Reader()).read(jobs.shift()!);
}

class Reader {
  readonly #worker = new Worker(new URL('./worker.ts', import.meta.url), { resourceLimits: { maxOldGenerationSizeMb: MEMORY } });
  #job: Job | undefined;
  #timer: NodeJS.Timeout | undefined;

  constructor() {
    readers++;
    this.#worker.on('message', ({ answer, code, error }) => {
      if (!this.#job) return; // It was stopped, and answered just too late.
      const job = this.#finish()!;
      free.push(this);
      this.#timer = setTimeout(() => { this.#leave(); void this.#worker.terminate(); }, IDLE).unref();
      next();
      if (answer) job.done(answer);
      else job.fail(/^PASSWORD|^WRONG_PASSWORD$/.test(code) ? Unreadable.locked(undefined, error) : new Unreadable(/LIMIT|TOO_LARGE/.test(code) ? 'it\'s too large when it\'s unpacked' : 'it\'s damaged, or something else than its name says', { cause: error }));
    });
    this.#worker.on('error', (e: any) => this.#stop(e.code === 'ERR_WORKER_OUT_OF_MEMORY' ? 'it needs too much memory' : 'the program that reads it stopped', e));
    this.#worker.on('exit', () => {
      this.#stop('the program that reads it stopped');
      readers--;
      this.#leave();
      next();
    });
  }

  read(job: Job) {
    this.#job = job;
    clearTimeout(this.#timer);
    this.#timer = setTimeout(() => this.#stop(`it takes more than ${SECONDS} seconds to read`), Number(SECONDS) * 1000);
    this.#worker.ref();
    this.#worker.postMessage({ what: job.what, name: job.name, data: job.data, sheet: job.sheet, password: job.password });
  }

  #finish() {
    const job = this.#job;
    this.#job = undefined;
    clearTimeout(this.#timer);
    this.#worker.unref(); // So that it doesn't keep the program running.
    return job;
  }

  #stop(why: string, cause?: Error) {
    this.#finish()?.fail(new Unreadable(why, { cause }));
    void this.#worker.terminate();
  }

  #leave() {
    if (free.includes(this)) free.splice(free.indexOf(this), 1);
  }
}
