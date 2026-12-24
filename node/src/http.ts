import { setTimeout as sleep } from 'node:timers/promises';
import { ConnectionError, SpeirError, serverError } from './errors.ts';

export interface RequestInfo {
  method: string;
  path: string;
  /** What was sent: JSON, or one JSON per line for bulk requests. */
  body: string | undefined;
  /** Missing when there was no answer. */
  status: number | undefined;
  ms: number;
}

export interface ConnectOptions {
  /** Needed when the server was started with `SPEIR_PASSWORD`. */
  password?: string;
  /** `elastic` unless the server was started with `SPEIR_USERNAME`. */
  username?: string;
  /** A key made with `createKey`, instead of the password. */
  apiKey?: string;
  /** How long to wait for an answer, in milliseconds: 60,000 unless you say. */
  timeout?: number;
  /** How often to try again when the server can't be reached: 3 times over about 2 seconds, which covers a restart. */
  retries?: number;
  /** Called after every request, for logs and timings. */
  onRequest?: (request: RequestInfo) => void;
}

/** The request never got there, so sending it again can't do anything twice. */
const NOT_SENT = ['ECONNREFUSED', 'ENOTFOUND', 'EAI_AGAIN', 'EHOSTUNREACH', 'UND_ERR_CONNECT_TIMEOUT'];

/** Requests at the same time. More wait their turn here, instead of as open connections that cost the server memory. */
const AT_ONCE = 64;

export class Http {
  #busy = 0;
  readonly #waiting: (() => void)[] = [];
  readonly #base: string;
  readonly #headers: Record<string, string> = {};
  readonly #timeout: number;
  readonly #retries: number;
  readonly #onRequest: ConnectOptions['onRequest'];

  constructor(address: string, options: ConnectOptions) {
    const url = new URL(address);
    if (!/^https?:$/.test(url.protocol)) throw new TypeError(`The address must start with http:// or https://, not ${url.protocol}`);
    const password = options.password ?? decodeURIComponent(url.password);
    const username = options.username ?? (decodeURIComponent(url.username) || 'elastic');
    if ('apiKey' in options && !options.apiKey) throw new TypeError('apiKey is empty. Leave it out if you don\'t use one');
    if (options.apiKey && password) throw new TypeError('Give either a password or an apiKey, not both');
    if (options.apiKey) this.#headers.authorization = `ApiKey ${options.apiKey}`;
    else if (password) this.#headers.authorization = `Basic ${Buffer.from(`${username}:${password}`).toString('base64')}`;
    this.#base = url.origin + url.pathname.replace(/\/+$/, '');
    this.#timeout = options.timeout ?? 60_000;
    this.#retries = options.retries ?? 3;
    this.#onRequest = options.onRequest;
  }

  /** `again`: whether doing the request twice is the same as doing it once. Then it's also retried when the connection broke halfway. */
  async send(method: string, path: string, body: unknown, again: boolean): Promise<{ status: number; body: any }> {
    if (this.#busy < AT_ONCE) this.#busy++;
    else await new Promise<void>((go) => this.#waiting.push(go));
    try { return await this.#send(method, path, body, again); } finally {
      const next = this.#waiting.shift();
      if (next) next(); else this.#busy--;
    }
  }

  async #send(method: string, path: string, body: unknown, again: boolean): Promise<{ status: number; body: any }> {
    const lines = Array.isArray(body);
    const text = body === undefined ? undefined : lines ? body.map((l) => (typeof l === 'string' ? l : JSON.stringify(l)) + '\n').join('') : JSON.stringify(body);
    const headers = text === undefined ? this.#headers : { ...this.#headers, 'content-type': lines ? 'application/x-ndjson' : 'application/json' };
    for (let attempt = 0; ; attempt++) {
      const started = performance.now();
      let status: number | undefined;
      let answer = '';
      let failure: any;
      try {
        const response = await fetch(this.#base + path, { method, headers, body: text, redirect: 'manual', signal: AbortSignal.timeout(this.#timeout) });
        answer = await response.text();
        status = response.status;
      } catch (e) { failure = e; }
      this.#onRequest?.({ method, path, body: text, status, ms: performance.now() - started });

      const code: string | undefined = failure?.cause?.code;
      const busy = status === 502 || status === 503 || status === 504;
      const retry = failure ? NOT_SENT.includes(code!) || (again && failure.name !== 'TimeoutError') : busy && again;
      if (retry && attempt < this.#retries) { await sleep(100 * 4 ** attempt); continue; }
      if (failure) {
        const why = failure.name === 'TimeoutError' ? `no answer within ${this.#timeout / 1000} seconds` : code === 'ECONNREFUSED' ? 'nothing is listening there. Is it running?' : failure.cause?.message || failure.message;
        throw new ConnectionError(`Can't reach Speir at ${this.#base}: ${why} (${method} ${path})`, failure);
      }
      return { status: status!, body: this.#read(method, path, status!, answer) };
    }
  }

  #read(method: string, path: string, status: number, answer: string): unknown {
    if (method === 'HEAD') {
      if (status === 200 || status === 404) return undefined;
      throw serverError(status, undefined, `${method} ${path}`);
    }
    let body: any;
    try { body = JSON.parse(answer); } catch {
      throw new SpeirError(status, 'not_json', `${this.#base} answered with status ${status} and something that isn't JSON. Is that Speir?`, `${method} ${path}`);
    }
    if (body?.error) throw serverError(status, body.error, `${method} ${path}`);
    return body;
  }
}
