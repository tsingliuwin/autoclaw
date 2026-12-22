# AGENTS.md

Guidance for AI coding agents (and humans) working in this repository.

## Rust rewrite (branch `rust-rewrite`)

AutoClaw 2.0 is being rewritten in Rust on the `rust-rewrite` branch. Until the rewrite is finished and merged, the TypeScript sources and the sections below describe the released 1.x program.

- The Rust program lives next to the old one: `Cargo.toml` plus `src/*.rs` (`agent.rs`, `batch.rs`, `cli.rs`, `config.rs`, `doctor.rs`, `llm.rs`, `output.rs`, `providers.rs`, `render/`, `render_cmd.rs`, `retry.rs`, `sandbox/`, `setup.rs`, `shell.rs`, `skill_cmd.rs`, `skills.rs`, `ui.rs`, `zip.rs`, `tools/`). Each file's header comment says what it owns. The command-line definitions are in `cli.rs`; `main.rs` only routes commands and handles interrupts.
- The tools in `tools/` keep the names, arguments and result text of 1.3.8 and are registered in its order: `core.rs` (shell, files, time) plus `background.rs`, `prompt_optimizer.rs`, `email.rs` (lettre, STARTTLS like Nodemailer, or implicit TLS on 465), `search.rs` (Tavily), `notify.rs` (Feishu/DingTalk/WeCom webhooks), `browser.rs` (`read_website`: the page is downloaded and its article extracted by the Readability port `dom_smoothie`, with no browser), `screenshot.rs` (`take_screenshot`: the page is handed to the `agent-browser` command-line tool, which owns the browser; every screenshot runs in a session of its own and closes it, and the result says how to install the tool when it is missing — the commands and arguments that depend on that tool's version are all in this file), `image.rs` (an OpenAI-compatible image API), then the render tools and the three background-process tools. Every tool that launches a command goes through the three gates in `core.rs`. The model-facing tools (`optimize_prompt`, `generate_image`) read the key, address and model the agent itself resolved, which `Agent::new` writes into the tool configuration. Requests to a loopback address go through a proxy-free client (`core::post`/`core::get`), whatever the proxy environment says; failures are reported without the URL, which for a webhook carries its token. The background processes write their log in plain write mode, not append: the shell on Windows cannot write to an append-only handle.
- The network tools are tested against servers the test starts on the loopback interface: `testsupport::MockLlm` (OpenAI-compatible streaming), `MockHttp` (any JSON or byte answer, with its content type when `start_with_type` is used; requests recorded) and `MockSmtp` (plain SMTP with scripted replies). `take_screenshot` is tested with a stand-in program that records its calls, so no test needs a browser. No test needs the network, an API key or a mail server.
- `setup.rs` holds the connection helpers (`normalize_base_url`, `test_connection`, `fetch_model_ids`) and the wizard, which asks its questions through a `Prompter` trait: the terminal implementation draws them with `inquire`, a scripted one walks the flow in a test. The terminal prompts are refused when standard input is not a terminal — on Windows `inquire` reads the console directly and would otherwise wait for ever in a non-interactive session. The wizard keeps the keys of the file it writes that it does not manage itself. `doctor.rs` is headless: every check reports passed / critical / detail, the command prints them and exits `0` when no critical check failed, `1` otherwise; it counts the tools as the agent registers them (a key from the environment counts). `tests/doctor_cli.rs` runs `doctor`, `setup` without a terminal and the conversation loop against the real executable with an isolated home directory.
- The conversation loop reads one task per line; `exit` and `quit` leave it, `/view` opens the last saved tool output in a pager (`more` on Windows, `$PAGER` or `less -R` elsewhere). Without an API key an interactive session offers the setup wizard, as 1.3.8 did.
- Before committing on this branch, run `cargo fmt --all --check`, `cargo clippy --all-targets -- -D warnings` and `cargo test`, and the same with `--no-default-features`, the build without the rendering engine. The program's `rust-version` (1.88) is the floor of that minimal build, set by its dependencies (`encoding_rs`, the ICU crates); the `render` feature needs a current stable compiler, because `takumi-core` 0.40.1 uses `if let` guards, which rustc 1.94 rejects (1.100 builds it).
- Rendering (`render/`, `tools/render.rs`, `render_cmd.rs`) is behind the `render` feature and uses the Takumi engine: an HTML fragment to a PNG/JPEG/WebP image, a vector SVG, an animated WebP/GIF/APNG or a paged PDF. The engine loads no fonts of its own, so every `FontSet` ends with a small built-in Latin font (Geist, SIL OFL, embedded from `assets/fonts/` — `THIRD_PARTY_LICENSES.md` names it) that only draws what no other font covers; the common system fonts are found in `render/fonts.rs`, registered under their file name (`msyh`, `NotoSansCJK-Regular`) and win. Colour emoji (COLR glyphs, e.g. `seguiemj.ttf` on Windows) and CJK render natively through those fonts. Tailwind utilities go in the `tw` attribute; a `class` attribute only matches CSS selectors. The `render_image` and `render_pdf` tools keep the names, arguments and result text of 1.3.8; `autoclaw render` and `autoclaw render-series` are the skills' `render.mjs` and `render-series.mjs` as commands, with the same arguments and output, so rendering needs no Node. The render tests run with `--no-fonts`/`font_paths: []` where the machine's fonts must not matter, and skip the parts that need a real font when the machine has none.
- Skills (`skills.rs`, `zip.rs`, `skill_cmd.rs`): packages in the `SKILL.md` format of the WorkBuddy skill store, found in three scopes — built-in, `~/.autoclaw/skills/` and `.autoclaw/skills/` — where a later scope shadows an earlier one with the same name, and listed in the system prompt one line per skill. The built-in skills are embedded in the executable: `build.rs` zips `skills/` with the program's own zip writer (`src/zip.rs`, included by path), and the executable unpacks the archive into `~/.autoclaw/cache/skills/<fingerprint>/` the first time it is needed, so a bare executable or a Docker image carries the skills. The unpack goes to a staging directory and is moved into place whole, so a directory that exists is complete. The zip reader refuses absolute paths, drive letters and `..` before writing anything, and installs validate every entry before the first file is written.
- The zip writer and reader (`zip.rs`) use `miniz_oxide` for deflate; the module depends on nothing else in the program so `build.rs` can use the writer.
- Batch mode (`batch.rs`) is built on `run_batch`, which is generic over the task runner: the worker pool, fail-fast and resume are tested with a fake runner, and `tests/batch_cli.rs` runs the real executable against a mock model endpoint that the test starts on the loopback interface (standard library only). The mock holds an answer until a given number of requests have arrived, so the parallelism test does not depend on how fast the machine is. The mock endpoints in `tests/` (`batch_cli.rs`, `doctor_cli.rs`) make each accepted socket blocking: on Windows it keeps the listener's non-blocking mode, and a read before the request arrived would fail instead of waiting.
- Ctrl+C, SIGTERM (Unix) and Ctrl+Break (Windows) all end the run the same way: "Goodbye! (Interrupted)" and, while a batch is in flight, exit code 130. `tests/batch_cli.rs` sends that signal to the real executable; on Windows it needs a console and is skipped without one.
- The sandbox is `src/sandbox/` with one backend per platform, each measured by running real confined commands:
  - Linux (`linux.rs`): Landlock for the filesystem, a hand-written seccomp filter for the network and dangerous syscalls, resource limits; kernels without Landlock fall back to bubblewrap.
  - Windows (`windows.rs`): AutoClaw re-runs its own executable with `--autoclaw-sandbox` as a helper, which starts the command with a low-integrity token inside a Job Object. The token cannot restrict network access, so `sandboxNet: false` is refused. MSYS programs such as Git Bash do not run at low integrity, so sandboxed commands run in PowerShell or cmd. `workspace-write` labels the workspace and `~/.autoclaw/tmp` as Low integrity.
  - macOS (`macos.rs`): `sandbox-exec` plus resource limits. This backend has only been type-checked; no macOS machine has run it yet.
- `maxProcesses` on Linux is a limit on everything the user runs: the kernel is asked what it already charges the user and the allowance is added on top. It is refused for root, whom the kernel does not limit.
- Tests: the Linux sandbox tests run this test binary's own workloads as the confined command (`sandbox::workload`, started as `<test binary> --exact <name> --ignored --nocapture`); the Windows tests start the real executable's helper (`tests/sandbox_windows.rs`). The workloads are ignored tests: in a normal run they must not execute, because `start_100_children` puts a hundred processes of the user on the machine in the middle of the suite, and the Linux process-limit tests measure exactly that count.
- Settings added by the rewrite: `sandboxNet` (default `true`), `maxMemoryMb`, `maxCpuSeconds`, `maxProcesses` (`0` or missing means unlimited).
- Packaging: the `Dockerfile` builds the executable in an Alpine container and runs it on Alpine (Alpine's C library is musl, so code that names glibc types — such as `libc::__rlimit_resource_t` — must be behind a `target_env = "gnu"` cfg) and runs it as an unprivileged user on Alpine; `--build-arg FEATURES=minimal` leaves out the rendering engine and the CJK and emoji fonts. `.dockerignore` keeps `target/` out of the build context and lets `THIRD_PARTY_LICENSES.md` in. `ALPINE_MIRROR` and `CRATES_MIRROR` are optional build arguments that name mirrors for the package index and the crate registry. The npm distribution is `npm/autoclaw` (the `autoclaw` launcher that runs the executable of the platform package installed next to it; `npm test` there runs its tests with Node's test runner) plus one package per platform made by `npm/pack.sh`. `install.sh` downloads a release archive, checks its SHA-256 and installs the executable. `.github/workflows/ci.yml` checks both builds on the three platforms and builds both images; `release.yml` runs on a `v*` tag and publishes the archives, their checksums and the npm packages — it has not run yet.

## Project Overview
**AutoClaw** is a hyper-lightweight AI agent designed for **massive scale automation** in **headless/containerized environments**.
It serves as the ideal "runtime" for executing LLM-driven tasks within Docker containers, allowing users to orchestrate thousands of agents simultaneously for complex parallel workflows.

**GitHub**: [https://github.com/tsingliuwin/autoclaw](https://github.com/tsingliuwin/autoclaw)

## Core Philosophy
- **Docker First**: Designed to run inside isolated containers (Alpine/Debian).
- **Massive Scalability**: Low resource footprint enables high-concurrency swarms.
- **Headless & Non-Interactive**: Zero GUI dependencies; optimized for CI/CD and Clusters.

Guard these properties when making changes: no new heavy dependencies, no interactive requirements on the headless path, and no features that assume a human is watching.

## Technology Stack
- **Runtime**: Node.js
- **Language**: TypeScript
- **Framework**: Commander.js
- **UI**: Inquirer (interactivity), Chalk (styling), Ora (spinners)
- **AI**: OpenAI SDK (any OpenAI-compatible endpoint)

## Directory Structure
- `src/`: Source code
  - `index.ts`: CLI entry point, config resolution and main loop.
  - `agent.ts`: Agent class handling LLM streaming, the tool loop, retries and step caps.
  - `providers.ts`: Provider presets (OpenAI-compatible endpoints as pure data).
  - `shell.ts`: Shell resolution (Git Bash/PowerShell/cmd/sh), spawn-based execution with process-tree kill and UTF-8/GBK decoding.
  - `sandbox.ts`: Sandbox policy (read-only / workspace-write / danger-full-access) with bwrap / sandbox-exec backends; Windows fail-closed.
  - `batch.ts`: Batch execution over JSONL task manifests (manifest parsing + per-task orchestration).
  - `doctor.ts`: Headless self-diagnosis for `autoclaw doctor` (config files, provider/endpoint/API key, live connection test, shell, registered tools, skills, browser status).
  - `setup.ts`: Connection test and model-catalog helpers shared by the setup wizard and doctor; kept free of inquirer so they stay unit-testable.
  - `skills.ts`: Skill system — SKILL.md parsing (zero-dependency YAML subset), scope discovery (builtin/user/project), system-prompt manifest, install/remove/pack.
  - `zip.ts`: Minimal dependency-free ZIP reader/writer (deflate + CRC32, deterministic output, zip-slip protection) for skill packages.
  - `truncate.ts`, `retry.ts`: Tool-output truncation and API retry helpers.
  - `tools/`: Tool modules (Shell, files, time, search, browser, screenshot, email, notify, image, render, prompt optimizer, background processes), each exporting a `ToolModule` registered in `tools/index.ts`.
  - `../skills/`: Built-in skill packages shipped with the npm package via the `files` field; user skills live in `~/.autoclaw/skills/`, project skills in `.autoclaw/skills/`. Three built-ins, layered: `code2media` is the universal HTML→image/SVG/PDF/animation engine; `poster-maker` and `invoice-maker` are independently optimized scenario skills (platform size specs, document layout conventions, quality checklists). Naming: the general engine is input→output named; scenario skills are named by the scenario (what the user gets), never by implementation.
  - `*.test.ts`: Vitest unit tests, run with `npm test`.
- `dist/`: Compiled JavaScript files.

## Getting Started

### Prerequisites
- Node.js installed.
- OpenAI API Key (or a compatible provider like DeepSeek, Kimi, Qwen, GLM).

### Installation (Development)
1.  Install dependencies:
    ```bash
    npm install
    ```
2.  Build the project:
    ```bash
    npm run build
    ```
3.  Run tests:
    ```bash
    npm test
    ```

### Installation (User)
```bash
npm install -g autoclaw
```

### Updating
```bash
npm update -g autoclaw
```

### Configuration
AutoClaw uses a hierarchical configuration system.

**Priority Order:**
1.  **CLI Arguments**: (`-m`, `-P`)
2.  **Environment Variables**: (`OPENAI_API_KEY`, `AUTOCLOW_*`, system vars)
3.  **Project Config**: (`./.autoclaw/setting.json`)
4.  **Global Config**: (`~/.autoclaw/setting.json`)

**Setup:**
Run `autoclaw setup` to configure the global JSON settings. `autoclaw doctor` reports the effective configuration headlessly (exit `0` = ready, `1` = a critical check failed) and never prompts.

**Security:**
Add `.autoclaw/` to `.gitignore` if using project-level config with secrets.

### Usage
Run the tool:
```bash
npm start
```
Or use the CLI command if installed globally:
```bash
autoclaw
```

## Concurrency Model
AutoClaw runs on a single Node.js event loop, and correctness of its shared state relies on that assumption. The batch worker pool, tool handlers, and streaming all interleave on one thread — never introduce worker threads or processes sharing this state. Any temporary global mutation must be re-entrancy safe by reference counting (see `runToolQuietly` in `src/agent.ts`: overlapping concurrent agents patch the same `console` object, and only the outermost call restores it). Task deadlines and durations use the monotonic clock (`performance.now()`), never wall-clock time.

## Conventions for Changes
- Before committing, run `npm test` and `npm run build`; both must pass.
- New tools should follow the `ToolModule` pattern in `src/tools/interface.ts` and be registered in `src/tools/index.ts`, with unit tests and mocked external services.
- Any tool that launches a model-supplied command must go through the shared gates in `src/tools/core.ts` — `destructiveCommandRefusal`, the sandbox policy, then `confirmCommandRun` — exactly as `execute_shell_command` and `start_background_process` do; never spawn such a command directly.
- Keep external services mocked in tests; the suite must never require network access or API keys.
- Documentation (README.md / README.zh-CN.md) must state what the code actually does — keep claims in sync with behavior, and mirror changes in both languages.
