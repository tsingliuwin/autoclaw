# Safety

English | [简体中文](SAFETY.zh-CN.md)

## What AutoClaw can do

AutoClaw executes model-generated shell commands, reads and writes files, downloads web pages, and can reach the network, send email, and push notifications to group chats. It is designed to run unattended (`-y -n`), which means **no human reviews individual commands before they run**.

## Status

AutoClaw has not undergone a security audit. Incorrect model output, defects, misconfiguration, or malicious input (including prompt injection carried in web pages, repository files, or tool results) may damage the host, modify or delete files, or disclose data or credentials.

## Built-in mitigations — and their limits

| Mitigation | What it does | What it does NOT do |
| --- | --- | --- |
| Destructive-command gate | Refuses clearly destructive patterns (`rm -rf`, `format`, `shutdown`, ...) even with `-y` | Not a complete blocklist; novel destructive commands can pass |
| Confirmation gate | Without `-y`, every command (`execute_shell_command` and `start_background_process` alike) needs approval on an attached terminal | Only covers command execution — file, web, email and notification tools never prompt. An unattended run has no terminal, so it needs `-y` to run commands at all, and then nothing is reviewed |
| Sensitive-path guard | `read_file`/`write_file` refuse AutoClaw's own credential stores and `.env*` files | `execute_shell_command` can still read those paths — the gate raises the bar, it is not a hard boundary |
| Sandbox, `workspace-write` / `read-only` | Linux: Landlock limits where commands may write, seccomp can block the network, resource limits bound memory, CPU and processes (kernels without Landlock fall back to bubblewrap when it is installed). Windows: commands run with a low-integrity token inside a Job Object that ends the whole process tree when AutoClaw exits, and the memory, CPU and process limits apply. macOS: `sandbox-exec` plus resource limits | Reads are not confined on Linux; Windows cannot block network access (`sandboxNet: false` is refused there); on Windows the sandboxed commands run in PowerShell or cmd; on Linux the limits are per user, so a process limit counts everything the user runs. The macOS backend has only been compiled, not run on a Mac |
| Network switch and resource limits | `sandboxNet: false` denies the sandboxed commands any network access (Linux); `maxMemoryMb`, `maxCpuSeconds`, `maxProcesses` stop one runaway task from exhausting the machine | Only the sandboxed modes enforce them: with the default `danger-full-access` nothing is confined |
| Step cap / wall-clock timeout | Bounds how long and how far a run can go | Does not judge what happens within the budget |
| Tool-result trimming | Keeps long outputs from flooding the model context | Does not sanitize content |
| Run log | Records what happened for post-hoc debugging | Records locally; it is not an audit service |

`--allow-dangerous` disables the destructive-command gate. Treat any run with it as fully trusted only if you also trust the task and everything the task can read.

The sandbox is a boundary of the operating system, not a virtual machine: processes confined by it still see the same file system and the same network namespace as AutoClaw itself. For workloads that must not see the host at all, run AutoClaw inside a container or a virtual machine as well — the default setting of AutoClaw alone (`danger-full-access`) confines nothing.

## Responsible use

- Run AutoClaw with the least privileges and file access the task requires; prefer a disposable container or VM for untrusted workloads, and `workspace-write` with `sandboxNet: false` inside it.
- Keep backups of anything AutoClaw can write.
- Do not put more credentials into `~/.autoclaw/setting.json` than the tasks need (each integration is optional).
- Review `~/.autoclaw/logs/runs.jsonl` after unattended runs.
- `autoclaw doctor` reports the effective configuration before you start.

## No warranty

AutoClaw is provided under the MIT License, without warranty of any kind. You are responsible for how you use it.
