// What's in files with a password, for the tabs that had it. It's only here in memory, under addresses that nobody can guess.
import { randomBytes } from 'node:crypto';

export interface Open { id: string; type: 'text/html; charset=utf-8' | 'application/pdf'; data: Buffer }

/** `minutes` is how long a file stays open after somebody last looked at it. With 0 it's shown once, and then it needs the password again. */
export class Unlocked {
  readonly minutes: number;
  /** In bytes. When there's more, the ones nobody looked at for longest go first. */
  readonly #most: number;
  readonly #open = new Map<string, Open & { until: number }>(); // The one that was used last is last.
  #size = 0;

  constructor(minutes: number, most = 64_000_000) {
    if (!(minutes >= 0 && minutes <= 1440)) throw new Error('UNLOCKED_MINUTES must be a number from 0 to 1440');
    [this.minutes, this.#most] = [minutes, most];
    setInterval(() => this.#clean(), 10_000).unref();
  }

  add(file: Open): string {
    const key = randomBytes(16).toString('hex');
    this.#open.set(key, { ...file, until: this.#until() });
    this.#size += file.data.length;
    this.#clean();
    return key;
  }

  /** `peek` only looks whether it's still open. */
  get(id: string, key: string, peek = false): Open | undefined {
    const file = this.#open.get(key);
    if (!file || file.id !== id) return undefined;
    if (file.until <= Date.now()) return void this.#remove(key);
    if (!peek) {
      this.#remove(key);
      if (this.minutes) { this.#open.set(key, { ...file, until: this.#until() }); this.#size += file.data.length; }
    }
    return file;
  }

  lock(id: string, key?: string): void {
    for (const [k, file] of this.#open) if (file.id === id && (key === undefined || k === key)) this.#remove(k);
  }

  #until = () => Date.now() + (this.minutes || 1) * 60_000;
  #remove(key: string): void {
    this.#size -= this.#open.get(key)?.data.length ?? 0;
    this.#open.delete(key);
  }
  #clean(): void {
    for (const [key, { until }] of this.#open) if (until <= Date.now() || (this.#size > this.#most && this.#open.size > 1)) this.#remove(key);
  }
}
