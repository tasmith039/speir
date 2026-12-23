import { type ChildProcess, spawn } from 'node:child_process';
import { once } from 'node:events';
import { existsSync, mkdtempSync, rmSync } from 'node:fs';
import { createServer } from 'node:net';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { Speir } from '../src/index.ts';

const binary = process.env.SPEIR_BINARY ?? join(import.meta.dirname, '../../target/release/speir');
if (!existsSync(binary)) throw new Error(`Build the server first, with cargo build --release (looked for ${binary})`);

export async function freePort(): Promise<number> {
  const s = createServer().listen(0, '127.0.0.1');
  await once(s, 'listening');
  const { port } = s.address() as { port: number };
  s.close();
  return port;
}

/** A real Speir on a temporary folder. */
export class Server {
  readonly dir = mkdtempSync(join(tmpdir(), 'speir-node-'));
  readonly env: Record<string, string>;
  port = 0;
  #process: ChildProcess | undefined;
  constructor(env: Record<string, string> = {}) { this.env = env; }

  get address() { return `http://127.0.0.1:${this.port}`; }

  launch() {
    this.#process = spawn(binary, { env: { ...process.env, SPEIR_LISTEN: `127.0.0.1:${this.port}`, SPEIR_DATA: this.dir, ...this.env }, stdio: 'ignore' });
  }
  async start(): Promise<this> {
    this.port ||= await freePort();
    this.launch();
    await new Speir(this.address, { password: this.env.SPEIR_PASSWORD }).ready();
    return this;
  }
  async stop() {
    const running = this.#process;
    this.#process = undefined;
    if (running?.exitCode === null) { running.kill('SIGKILL'); await once(running, 'exit'); }
  }
  async end() { await this.stop(); rmSync(this.dir, { recursive: true }); }
}
