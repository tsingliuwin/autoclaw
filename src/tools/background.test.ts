import { describe, expect, it, vi, afterAll } from 'vitest';
import * as fs from 'node:fs';
import * as os from 'node:os';
import * as path from 'node:path';
import inquirer from 'inquirer';
import { CheckBackgroundProcessTool, StartBackgroundProcessTool, StopBackgroundProcessTool } from './background.js';

vi.mock('inquirer', () => ({ default: { prompt: vi.fn() } }));

async function waitFor(cond: () => boolean | Promise<boolean>, timeoutMs = 10000): Promise<boolean> {
  const t0 = Date.now();
  while (Date.now() - t0 < timeoutMs) {
    if (await cond()) return true;
    await new Promise(r => setTimeout(r, 100));
  }
  return cond();
}

function newMarker(): string {
  return path.join(os.tmpdir(), `autoclaw-bg-${process.pid}-${Date.now()}-${Math.random().toString(36).slice(2)}.marker`);
}

// All this command does is write a marker file — which also shows whether a
// process was really spawned. With text 'rm -rf demo' the command line
// matches the destructive-command gate.
function markerCommand(marker: string, text: string): string {
  return `node -e "require('fs').writeFileSync(process.argv[1],process.argv[2])" "${marker.replace(/\\/g, '/')}" "${text}"`;
}

describe('background process tools', () => {
  const originalTTY = process.stdin.isTTY;
  const setTTY = (value: boolean | undefined) =>
    Object.defineProperty(process.stdin, 'isTTY', { value, configurable: true });
  const prompt = vi.mocked(inquirer.prompt);

  afterAll(() => {
    setTTY(originalTTY);
  });

  it('starts a process, reports its output, and observes its exit', { timeout: 30000 }, async () => {
    const start = await StartBackgroundProcessTool.handler(
      { command: 'node -e "console.log(\'bg hello\'); setTimeout(()=>process.exit(0), 400)"', rationale: 'test' },
      { autoConfirm: true }
    );
    expect(start).toContain('Background process started.');
    const id = /handle id: (bg-[\w-]+)/.exec(start)![1];
    const logPath = /log: (.+)/.exec(start)![1].trim();
    expect(fs.existsSync(logPath)).toBe(true);

    const during = await CheckBackgroundProcessTool.handler({ id }, {});
    expect(during).toContain(id);
    expect(during).toMatch(/running|exited/);

    const exited = await waitFor(() => CheckBackgroundProcessTool.handler({ id }, {}).then(r => r.includes('exited (code: 0)')));
    expect(exited).toBe(true);
    const final = await CheckBackgroundProcessTool.handler({ id }, {});
    expect(final).toContain('bg hello');
  }, 30000);

  it('stops a long-running background process via the tree', { timeout: 30000 }, async () => {
    const start = await StartBackgroundProcessTool.handler(
      { command: 'node -e "setInterval(()=>console.log(\'tick\'),100)"', rationale: 'test' },
      { autoConfirm: true }
    );
    const id = /handle id: (bg-[\w-]+)/.exec(start)![1];

    const hasTicks = await waitFor(() => CheckBackgroundProcessTool.handler({ id }, {}).then(r => r.includes('tick')));
    expect(hasTicks).toBe(true);

    const stopped = await StopBackgroundProcessTool.handler({ id }, {});
    expect(stopped).toContain('terminated');

    const after = await CheckBackgroundProcessTool.handler({ id }, {});
    expect(after).toContain('exited');
  });

  it('blocks destructive background commands even with autoConfirm', async () => {
    const result = await StartBackgroundProcessTool.handler(
      { command: markerCommand(newMarker(), 'rm -rf demo'), rationale: 'test' },
      { autoConfirm: true }
    );
    expect(result).toContain('blocked by AutoClaw safety policy');
    expect(result).toContain('--allow-dangerous');
  });

  it('lets allowDangerous start a command the gate would block', { timeout: 30000 }, async () => {
    const marker = newMarker();
    const result = await StartBackgroundProcessTool.handler(
      { command: markerCommand(marker, 'rm -rf demo'), rationale: 'test' },
      { autoConfirm: true, allowDangerous: true }
    );
    expect(result).toContain('Background process started.');
    expect(await waitFor(() => fs.existsSync(marker))).toBe(true);
    fs.rmSync(marker, { force: true });
  });

  it('denies the start without --yes when stdin is not a TTY, and starts nothing', async () => {
    setTTY(false);

    // Control: the same benign command is approved and runs with --yes.
    const approvedMarker = newMarker();
    const approved = await StartBackgroundProcessTool.handler(
      { command: markerCommand(approvedMarker, 'approved'), rationale: 'test' },
      { autoConfirm: true }
    );
    expect(approved).toContain('Background process started.');
    expect(await waitFor(() => fs.existsSync(approvedMarker))).toBe(true);
    fs.rmSync(approvedMarker, { force: true });

    const deniedMarker = newMarker();
    const result = await StartBackgroundProcessTool.handler(
      { command: markerCommand(deniedMarker, 'denied'), rationale: 'test' },
      {}
    );

    expect(result).toContain('no interactive terminal is attached');
    expect(result).toContain('--yes');
    expect(result).not.toContain('Background process started.');
    // Had it been spawned, the marker would appear well within a second.
    await new Promise(r => setTimeout(r, 1500));
    expect(fs.existsSync(deniedMarker)).toBe(false);
  });

  it('asks before starting when a terminal is attached and --yes is not given', { timeout: 30000 }, async () => {
    setTTY(true);
    prompt.mockResolvedValueOnce({ confirm: false } as any);
    const denied = await StartBackgroundProcessTool.handler(
      { command: 'node -e "setTimeout(()=>{}, 30000)"', rationale: 'test' },
      {}
    );
    expect(prompt).toHaveBeenCalledTimes(1);
    expect(denied).toBe('User denied command execution.');

    prompt.mockResolvedValueOnce({ confirm: true } as any);
    const start = await StartBackgroundProcessTool.handler(
      { command: 'node -e "console.log(\'approved\')"', rationale: 'test' },
      {}
    );
    expect(start).toContain('Background process started.');
    const id = /handle id: (bg-[\w-]+)/.exec(start)![1];
    const exited = await waitFor(() => CheckBackgroundProcessTool.handler({ id }, {}).then(r => r.includes('exited (code: 0)')));
    expect(exited).toBe(true);
  });

  it('returns readable errors for unknown handles', async () => {
    const r1 = await CheckBackgroundProcessTool.handler({ id: 'bg-nope' }, {});
    expect(r1).toContain('unknown background process id');
    const r2 = await StopBackgroundProcessTool.handler({ id: 'bg-nope' }, {});
    expect(r2).toContain('unknown background process id');
  });
});
