import * as fs from 'fs/promises';
import * as path from 'path';
import inquirer from 'inquirer';
import chalk from 'chalk';
import { ToolModule } from './interface.js';
import { execShellCommand } from '../shell.js';
import { resolveSandboxMode, sandboxBackend, sandboxedInvocation } from '../sandbox.js';
import * as os from 'os';

const DEFAULT_SHELL_TIMEOUT_MS = 120000;
const SHELL_MAX_BUFFER = 10 * 1024 * 1024;
// Bounded reads keep a huge file from exhausting memory or the model context;
// the agent-level truncation in truncate.ts applies on top of this.
const READ_FILE_MAX_BYTES = 1024 * 1024;

// Even with -y, an unattended agent must not execute clearly destructive
// commands — a poisoned tool result (e.g. prompt injection via a web page)
// would otherwise reach the shell directly. Matched commands are refused
// with a message the model can act on; --allow-dangerous overrides.
export const DANGEROUS_PATTERNS: { re: RegExp; label: string }[] = [
  { re: /\brm\s+(?:-\w+\s+)*-\w*[rR]\w*[fF]\b/, label: 'rm with recursive+force' },
  { re: /\b(?:rd|rmdir|del|erase)\s+\/[sS]\b/, label: 'Windows recursive delete (rd/del /s)' },
  { re: /\bRemove-Item\b[^;\n]*-(?:Recurse[^;\n]*Force|Force[^;\n]*Recurse)/i, label: 'PowerShell Remove-Item -Recurse -Force' },
  { re: /\b(?:format|diskpart)\b/i, label: 'disk format / diskpart' },
  { re: /\bmkfs(?:\.\w+)?\b/i, label: 'mkfs' },
  { re: /\bdd\b[^|]*\bof=/i, label: 'dd raw write' },
  { re: /(?:>>?|tee)\s*\/dev\/(?:sd|nvme|hd|vd)[a-z]/i, label: 'write to block device' },
  { re: /\b(?:shutdown|reboot|halt|poweroff)\b/i, label: 'host power control' },
  { re: /\breg\s+delete\b/i, label: 'registry delete' }
];

export function matchDangerousPattern(command: string): string | null {
  const hit = DANGEROUS_PATTERNS.find(p => p.re.test(command));
  return hit ? hit.label : null;
}

// Destructive-command gate shared by every tool that launches a command, so
// foreground shell and background starts cannot drift apart: a matched
// command is refused even with --yes unless --allow-dangerous is set.
// Returns the refusal for the model, or null when the command may run.
export function destructiveCommandRefusal(command: string, config: any, notDone: 'executed' | 'started'): string | null {
  if (config?.allowDangerous) return null;
  const label = matchDangerousPattern(command);
  if (!label) return null;
  console.log(chalk.red(`\n[blocked] ${label}`));
  return `Error: command blocked by AutoClaw safety policy (matched: ${label}). It was NOT ${notDone}. If this task genuinely requires it, the user must restart AutoClaw with --allow-dangerous; otherwise find a safer way to achieve the same goal.`;
}

// An unattended agent reads web pages and repos; a prompt injection must not
// end up reading AutoClaw's own credential stores (or classic .env files)
// and exfiltrating them. Blocked for read_file/write_file unless
// --allow-dangerous. execute_shell_command is not pattern-restricted here.
export function isSensitivePath(p: string): boolean {
  const norm = path.normalize(String(p)).toLowerCase();
  const protectedFiles = [
    path.join(os.homedir(), '.autoclaw', 'setting.json').toLowerCase(),
    path.join(os.homedir(), '.autoclaw', '.env').toLowerCase(),
    path.join(process.cwd(), '.autoclaw', 'setting.json').toLowerCase()
  ];
  if (protectedFiles.includes(norm)) return true;
  return path.basename(norm).startsWith('.env');
}

function sensitivePathBlock(p: string, verb: 'read' | 'write'): string {
  return `Error: ${p} is blocked by AutoClaw safety policy (credential/secret store). It was NOT ${verb === 'read' ? 'read' : 'written'}. If this task genuinely requires it, restart AutoClaw with --allow-dangerous.`;
}

// Confirmation gate, shared for the same reason: --yes approves everything;
// otherwise a human on an attached terminal is asked, and an unattended run
// is denied rather than left hanging on a prompt nobody can answer. Returns
// null when the command may run, else the message for the model.
export async function confirmCommandRun(config: any, subject: 'shell command' | 'background process'): Promise<string | null> {
  if (config?.autoConfirm) {
    console.log(chalk.gray('(Auto-confirming command execution due to --yes flag)'));
    return null;
  }
  if (!process.stdin.isTTY) {
    return `Denied: this ${subject} requires user confirmation, but no interactive terminal is attached. Re-run with --yes (or -y) to allow unattended execution.`;
  }
  const { confirm } = await inquirer.prompt([
    {
      type: 'confirm',
      name: 'confirm',
      message: 'Do you want to run this command?',
      default: false
    }
  ]);
  return confirm ? null : 'User denied command execution.';
}

export const ShellTool: ToolModule = {
  name: "Shell Execution",
  definition: {
    type: "function",
    function: {
      name: "execute_shell_command",
      description: "Execute a shell command on the host machine. Use this to run scripts, list files, or interact with the system.",
      parameters: {
        type: "object",
        properties: {
          command: { type: "string", description: "The shell command to execute." },
          rationale: { type: "string", description: "Explain why you are running this command." }
        },
        required: ["command", "rationale"]
      }
    }
  },
  handler: async (args: any, config: any) => {
    console.log(chalk.yellow(`\nAI wants to execute: `) + chalk.bold(args.command));
    console.log(chalk.dim(`Reason: ${args.rationale}`));

    // Safety gate runs first: blocked commands are refused even with --yes.
    const refusal = destructiveCommandRefusal(args.command, config, 'executed');
    if (refusal) return refusal;

    const timeoutMs = Number(config?.shellTimeout || process.env.AUTOCLOW_SHELL_TIMEOUT || DEFAULT_SHELL_TIMEOUT_MS);

    // Sandbox policy: non-default modes wrap the invocation in a platform
    // backend, or refuse (fail-closed) when no backend exists.
    const sandboxMode = resolveSandboxMode(config);
    let sandboxed;
    if (sandboxMode !== 'danger-full-access') {
      const backend = sandboxBackend();
      if (!backend.available) {
        return `Error: sandbox mode "${sandboxMode}" is configured but no sandbox backend is available: ${backend.detail}`;
      }
      const inv = sandboxedInvocation(args.command, sandboxMode, process.cwd());
      if ('blocked' in inv) {
        return `Error: sandbox mode "${sandboxMode}" cannot wrap this command: ${inv.detail}`;
      }
      sandboxed = inv;
    }

    const denied = await confirmCommandRun(config, 'shell command');
    if (denied) return denied;

    try {
      const r = await execShellCommand(args.command, { timeoutMs, maxBuffer: SHELL_MAX_BUFFER, sandboxed });
      if (r.timedOut) {
        return `Command timed out after ${timeoutMs}ms and was terminated.\nStdout: ${r.stdout}\nStderr: ${r.stderr}`;
      }
      return (
        r.stdout +
        (r.truncated ? '\n[AutoClaw] Output truncated at the buffer limit.' : '') +
        (r.stderr ? `\nStderr: ${r.stderr}` : '')
      );
    } catch (error: any) {
      return `Command failed: ${error.message}\nStdout: ${error.stdout}\nStderr: ${error.stderr}`;
    }
  }
};

export const ReadFileTool: ToolModule = {
  name: "File Reader",
  definition: {
    type: "function",
    function: {
      name: "read_file",
      description: "Read the content of a file.",
      parameters: {
        type: "object",
        properties: {
          path: { type: "string", description: "The path to the file to read." }
        },
        required: ["path"]
      }
    }
  },
  handler: async (args: any, config: any) => {
    if (!config?.allowDangerous && isSensitivePath(args.path)) {
      return sensitivePathBlock(args.path, 'read');
    }
    let fh;
    try {
      fh = await fs.open(args.path, 'r');
      const buf = Buffer.alloc(READ_FILE_MAX_BYTES);
      const { bytesRead } = await fh.read(buf, 0, READ_FILE_MAX_BYTES, 0);
      const slice = buf.subarray(0, bytesRead);
      // NUL bytes are the reliable tell for binary content; returning them
      // as "utf-8" would only hand the model mojibake.
      if (slice.includes(0)) {
        return `Error: ${args.path} looks like a binary file (${bytesRead} bytes read). Inspect it with execute_shell_command instead (e.g. strings, xxd, file).`;
      }
      const content = slice.toString('utf-8');
      if (bytesRead === READ_FILE_MAX_BYTES) {
        const { size } = await fh.stat();
        return `${content}\n[AutoClaw] File truncated at ${READ_FILE_MAX_BYTES} bytes (file is ${size} bytes). Use execute_shell_command to read specific ranges.`;
      }
      return content;
    } catch (error: any) {
      return `Error reading file: ${error.message}`;
    } finally {
      await fh?.close();
    }
  }
};

export const WriteFileTool: ToolModule = {
  name: "File Writer",
  definition: {
    type: "function",
    function: {
      name: "write_file",
      description: "Write content to a file. Overwrites existing files.",
      parameters: {
        type: "object",
        properties: {
          path: { type: "string", description: "The path to the file to write." },
          content: { type: "string", description: "The content to write." }
        },
        required: ["path", "content"]
      }
    }
  },
  handler: async (args: any, config: any) => {
    if (!config?.allowDangerous && isSensitivePath(args.path)) {
      return sensitivePathBlock(args.path, 'write');
    }
    try {
      await fs.mkdir(path.dirname(args.path), { recursive: true });
      await fs.writeFile(args.path, args.content, 'utf-8');
      return `Successfully wrote to ${args.path}`;
    } catch (error: any) {
      return `Error writing file: ${error.message}`;
    }
  }
};

export const DateTimeTool: ToolModule = {
  name: "Date & Time",
  definition: {
    type: "function",
    function: {
      name: "get_current_datetime",
      description: "Get the current system date and time. Use this when the user refers to relative dates (like 'today', 'next week', 'this March') to ensure accuracy.",
      parameters: {
        type: "object",
        properties: {},
        required: []
      }
    }
  },
  handler: async () => {
    const now = new Date();
    return JSON.stringify({
      iso: now.toISOString(),
      local: now.toLocaleString(),
      timezone: Intl.DateTimeFormat().resolvedOptions().timeZone,
      weekday: now.toLocaleDateString('en-US', { weekday: 'long' })
    }, null, 2);
  }
};
