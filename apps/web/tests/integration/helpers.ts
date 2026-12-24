// Shared helpers for real-engine integration tests: locating/building the
// engine binaries, spawning an engine process, temp git repos, WS event
// collection and polling.

import { execFileSync, spawn, type ChildProcess } from 'node:child_process';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

import type {
  ConnectionState,
  EngineConnection,
  RunOutputChunk,
  StreamHandlers,
} from '../../src/bridge/types';
import type { AttachResult, EventEnvelope } from '../../src/engine/types';

const testDir = path.dirname(fileURLToPath(import.meta.url));
export const repoRoot = path.resolve(testDir, '../../../..');
const binExt = process.platform === 'win32' ? '.exe' : '';
export const engineBin = path.join(repoRoot, 'target', 'debug', `basaka-engine${binExt}`);
export const fixtureAgentBin = path.join(
  repoRoot,
  'target',
  'debug',
  `basaka-fixture-agent${binExt}`,
);

export interface Collected {
  states: ConnectionState[];
  hellos: number[];
  events: EventEnvelope[];
  snapshots: AttachResult[];
  outputs: RunOutputChunk[];
  resyncs: Array<{ latestSeq: number; reason: string }>;
  runResyncs: string[];
  errors: Array<{ op: string; code: string; message: string }>;
}

export function createCollector(): Collected {
  return {
    states: [],
    hellos: [],
    events: [],
    snapshots: [],
    outputs: [],
    resyncs: [],
    runResyncs: [],
    errors: [],
  };
}

export function handlersFor(collected: Collected): StreamHandlers {
  return {
    onHello: (latestSeq) => collected.hellos.push(latestSeq),
    onEvent: (event) => collected.events.push(event),
    onRunSnapshot: (snapshot) => collected.snapshots.push(snapshot),
    onRunOutput: (chunk) => collected.outputs.push(chunk),
    onResyncRequired: (latestSeq, reason) => collected.resyncs.push({ latestSeq, reason }),
    onRunResyncRequired: (runId) => collected.runResyncs.push(runId),
    onConnectionState: (state) => collected.states.push(state),
    onProtocolError: (op, code, message) => collected.errors.push({ op, code, message }),
  };
}

export function sleep(ms: number): Promise<void> {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

export async function waitFor<T>(
  label: string,
  timeoutMs: number,
  probe: () => T | undefined | null | false | Promise<T | undefined | null | false>,
  intervalMs = 50,
): Promise<T> {
  const deadline = Date.now() + timeoutMs;
  for (;;) {
    const value = await probe();
    if (value) {
      return value;
    }
    if (Date.now() > deadline) {
      throw new Error(`timed out after ${timeoutMs}ms waiting for ${label}`);
    }
    await sleep(intervalMs);
  }
}

const gitEnv = {
  ...process.env,
  GIT_TERMINAL_PROMPT: '0',
  LC_ALL: 'C',
  LANG: 'C',
};

export function git(cwd: string, args: string[]): string {
  return execFileSync('git', args, {
    cwd,
    env: gitEnv,
    encoding: 'utf8',
    stdio: ['ignore', 'pipe', 'pipe'],
  }).trim();
}

export function commitFile(cwd: string, file: string, content: string, message: string): string {
  writeFileSync(path.join(cwd, file), content);
  git(cwd, ['add', '-A']);
  git(cwd, ['commit', '-q', '-m', message]);
  return git(cwd, ['rev-parse', 'HEAD']);
}

export function createTempDir(prefix: string): string {
  return mkdtempSync(path.join(tmpdir(), prefix));
}

/** Initialize a git repo on branch `main` with deterministic test config. */
export function initTestRepo(dir: string): void {
  mkdirSync(dir, { recursive: true });
  git(dir, ['init', '-q', '-b', 'main']);
  git(dir, ['config', 'user.name', 'Basaka E2E']);
  git(dir, ['config', 'user.email', 'e2e@example.com']);
  git(dir, ['config', 'core.autocrlf', 'false']);
  git(dir, ['config', 'commit.gpgsign', 'false']);
  git(dir, ['config', 'tag.gpgsign', 'false']);
}

export function maxSeq(events: EventEnvelope[]): number {
  let max = 0;
  for (const event of events) {
    if (event.seq > max) {
      max = event.seq;
    }
  }
  return max;
}

export function containsAscii(bytes: Uint8Array, needle: string): boolean {
  const target = Array.from(needle, (char) => char.charCodeAt(0));
  outer: for (let i = 0; i + target.length <= bytes.length; i += 1) {
    for (let j = 0; j < target.length; j += 1) {
      if (bytes[i + j] !== target[j]) {
        continue outer;
      }
    }
    return true;
  }
  return false;
}

export function concatBytes(chunks: RunOutputChunk[]): Uint8Array {
  let total = 0;
  for (const chunk of chunks) {
    total += chunk.data.length;
  }
  const out = new Uint8Array(total);
  let offset = 0;
  for (const chunk of chunks) {
    out.set(chunk.data, offset);
    offset += chunk.data.length;
  }
  return out;
}

export function killTree(child: ChildProcess): void {
  if (!child.pid) {
    return;
  }
  if (process.platform === 'win32') {
    try {
      execFileSync('taskkill', ['/PID', String(child.pid), '/T', '/F'], {
        stdio: 'ignore',
      });
    } catch {
      child.kill();
    }
  } else {
    child.kill('SIGTERM');
  }
}

/** Build `basaka-engine` + `basaka-fixture-agent` into target/debug. */
export function buildEngineBins(): void {
  const env: NodeJS.ProcessEnv = { ...process.env };
  if (!env.RUSTUP_HOME) {
    env.RUSTUP_HOME =
      process.platform === 'win32'
        ? 'D:/Rust/.rustup'
        : path.join(process.env.HOME ?? tmpdir(), '.rustup');
  }
  if (!env.CARGO_HOME) {
    env.CARGO_HOME =
      process.platform === 'win32'
        ? 'D:/Rust/.cargo'
        : path.join(process.env.HOME ?? tmpdir(), '.cargo');
  }
  try {
    execFileSync('cargo', ['build', '-p', 'basaka-engine', '--bins'], {
      cwd: repoRoot,
      env,
      encoding: 'utf8',
      stdio: ['ignore', 'pipe', 'pipe'],
    });
  } catch (error) {
    const err = error as { stderr?: string; stdout?: string; message?: string };
    throw new Error(
      `cargo build -p basaka-engine --bins failed:\n${err.stderr ?? ''}\n${err.stdout ?? ''}\n${
        err.message ?? ''
      }`,
    );
  }
  if (!existsSync(engineBin)) {
    throw new Error(`engine binary not found after build: ${engineBin}`);
  }
  if (!existsSync(fixtureAgentBin)) {
    throw new Error(`fixture agent binary not found after build: ${fixtureAgentBin}`);
  }
}

export interface EngineHandle {
  child: ChildProcess;
  connection: EngineConnection;
  stop(): Promise<void>;
}

export interface StartEngineOptions {
  repoDir: string;
  tokenFile: string;
  env?: NodeJS.ProcessEnv;
}

/** Spawn the engine on an ephemeral port, wait for its address line + token. */
export async function startEngine(options: StartEngineOptions): Promise<EngineHandle> {
  const child = spawn(
    engineBin,
    ['--repo', options.repoDir, '--port', '0', '--token-file', options.tokenFile],
    {
      cwd: repoRoot,
      env: { ...process.env, ...options.env },
      stdio: ['ignore', 'pipe', 'pipe'],
      windowsHide: true,
    },
  );
  let stdout = '';
  let stderr = '';
  child.stderr?.on('data', (chunk: Buffer) => {
    stderr += chunk.toString();
  });
  const addressLine = await new Promise<string>((resolve, reject) => {
    const timer = setTimeout(() => {
      reject(
        new Error(`engine did not print its address; stdout=${stdout} stderr=${stderr}`),
      );
    }, 20000);
    child.stdout?.on('data', (chunk: Buffer) => {
      stdout += chunk.toString();
      const newline = stdout.indexOf('\n');
      if (newline >= 0) {
        clearTimeout(timer);
        resolve(stdout.slice(0, newline).trim());
      }
    });
    child.once('exit', (code) => {
      clearTimeout(timer);
      reject(new Error(`engine exited early (code ${code}); stderr=${stderr}`));
    });
  });
  const info = JSON.parse(addressLine) as { address: string; port: number };
  if (!info.address || !info.port) {
    throw new Error(`unexpected engine address line: ${addressLine}`);
  }
  const token = await waitFor('engine token file', 5000, () => {
    if (!existsSync(options.tokenFile)) {
      return undefined;
    }
    const value = readFileSync(options.tokenFile, 'utf8').trim();
    return value.length > 0 ? value : undefined;
  });
  return {
    child,
    connection: { baseUrl: `http://${info.address}`, token },
    async stop() {
      killTree(child);
      await sleep(300);
    },
  };
}
