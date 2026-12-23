# AutoClaw 🦞

[![NPM Version](https://img.shields.io/npm/v/autoclaw.svg?style=flat-square)](https://www.npmjs.com/package/autoclaw)
[![NPM Downloads](https://img.shields.io/npm/dm/autoclaw.svg?style=flat-square)](https://www.npmjs.com/package/autoclaw)
[![GitHub](https://img.shields.io/badge/GitHub-Repository-blue?logo=github&style=flat-square)](https://github.com/tsingliuwin/autoclaw)
[![License](https://img.shields.io/npm/l/autoclaw.svg?style=flat-square)](https://github.com/tsingliuwin/autoclaw/blob/main/LICENSE)
[![Safety](https://img.shields.io/badge/Safety-Notice-yellow?style=flat-square)](./SAFETY.md)
[![PRs Welcome](https://img.shields.io/badge/PRs-welcome-brightgreen.svg?style=flat-square)](http://makeapullrequest.com)

**The Engineering-First Headless Agent Framework: Stable, Scalable Automation for the Post-Vision Era.**

English | [简体中文](./README.zh-CN.md)

---

🔗 **GitHub Repository**: [https://github.com/tsingliuwin/autoclaw](https://github.com/tsingliuwin/autoclaw)

---

AutoClaw is a high-stability, open-source automation framework specifically engineered for **headless systems**.

Unlike "screen-seeing" agents (such as OpenClaw) that rely on visual interpretation, AutoClaw is built on a foundation of precise command-driven execution. This makes it significantly more **stable**, **robust from an engineering perspective**, and **easier to scale** across complex environments—whether it's a local server, a CI/CD pipeline, or thousands of containerized nodes.

Since version 2.0 AutoClaw is a single Rust executable. It runs a batch of 200 tasks in about **10–20 MB** of memory (the TypeScript 1.x needed about 175 MB), so a machine that used to run a dozen agents runs hundreds.

## Why AutoClaw?
- 🐳 **Docker Native**: Built to run safely inside containers. The image is one executable on Alpine: 18 MB without the rendering engine, 138 MB with it and the Chinese fonts.
- 🚀 **Better Engineering**: Operates via precise system APIs and shell commands rather than unstable visual recognition, ensuring deterministic outcomes.
- 🛡️ **Superior Stability**: Immune to issues like UI rendering, screen resolution, or network lag that plague vision-based agents.
- 📈 **Massive Scalability**: Low resource consumption allows orchestrating thousands of instances (e.g., in K8s) for true automation swarms.
- 🔒 **Native Sandbox**: On Linux, Windows and macOS, commands can be confined to the workspace, denied network access and bounded in memory, CPU and processes.
- 🔌 **Swarm Ready**: Stateless design allows for easy orchestration via K8s, Docker Swarm, or simple shell loops.
- 🧩 **Extensible Integrations**: Built-in support for Web Search (Tavily), Email (SMTP), and Notification Webhooks (Feishu, DingTalk, WeCom).

## Features

- 📜 **Headless Execution**: No GUI required — pure terminal efficiency. Core operation is shell + file I/O; web pages are read without a browser.
- 🤖 **Non-Interactive Mode**: Intelligent flag handling (`-y`, `--no-interactive`) for zero-touch automation.
- 📂 **Universal Control**: From simple file I/O to complex system administration.
- 🐝 **Batch Mode**: Feed a JSONL manifest and each task runs in a fresh, isolated agent — with concurrency, `--resume` and incrementally persisted results for long unattended runs.
- 📦 **Skills**: Portable `SKILL.md` capability packages (three built in, embedded in the executable) that bundle instructions, scripts and templates.
- 🖥️ **Background Processes**: start long-lived commands (dev servers, watchers) detached and poll their output without blocking the run — gated exactly like foreground shell commands.
- 🛡️ **Safety Rails**: confirmation gate, destructive-command gate, credential-file guard, sandbox with resource limits, step cap, wall-clock timeout, and API retries — designed for machines nobody is watching.
- 🧠 **Context Aware**: Provides accurate OS, system and time context so relative dates ("today", "next Monday") are handled correctly.
- 🌐 **Web Search**: Integrated with Tavily for real-time information retrieval.
- 🌍 **Web Reading & Screenshots**: `read_website` extracts the article text of a page after a plain download — no browser needed, so it works in every container. `take_screenshot` hands the page to [`agent-browser`](https://agent-browser.dev) (Vercel's open-source browser tool for agents), which must be installed separately.
- 🎨 **Image Generation**: DALL-E compatible image generation via any OpenAI-compatible images API.
- 🖼️ **Deterministic Image Rendering** (`render_image`): HTML + Tailwind templates rendered into PNG/JPEG/WebP/SVG, plus animations (animated WebP/GIF/APNG from CSS `@keyframes`). Fully offline, no browser, milliseconds per render — for OG cards, banners, badges and data cards where exact text and layout matter.
- 📄 **PDF Rendering** (`render_pdf`): HTML templates rendered into paged PDFs with selectable text, repeating headers/footers and page counters. Fully offline, no browser — for invoices, reports and certificates.
- 🕒 **Time Accuracy**: Built-in tool to get precise system date and time for correct temporal context.
- 📧 **Communication**: Send emails and push notifications to chat groups automatically.

## Tech Stack
- **Language**: Rust (a single executable; no runtime to install)
- **Runtime**: Tokio for asynchronous I/O; one process runs a whole batch
- **Model**: any OpenAI-compatible endpoint over HTTPS (DeepSeek, Kimi, Qwen, GLM, Ollama, …)
- **Web tools**: `dom_smoothie` (a Rust port of Readability) for `read_website`; `agent-browser` for `take_screenshot`
- **Rendering**: the Rust [Takumi](https://github.com/WeTopUI/takumi) engine — powers `render_image` / `render_pdf` and the `autoclaw render` command, no browser
- **Mail**: `lettre` (SMTP with STARTTLS or implicit TLS)

## Installation

### User Installation
Install globally via npm — the package brings the executable built for your platform (Linux, macOS or Windows on x64 or arm64); the `autoclaw` command it installs is a small launcher, so Node is needed to install it and to start it — the executable itself needs none:
```bash
npm install -g autoclaw
```
Or, on Linux and macOS, download the executable of a release directly (the script checks the archive's SHA-256 and installs into `~/.local/bin`):
```bash
curl -fsSL https://raw.githubusercontent.com/tsingliuwin/autoclaw/main/install.sh | sh
```
On Windows, `install.bat` in the repository does the npm installation for you. The archives are on the [releases page](https://github.com/tsingliuwin/autoclaw/releases).

### Development Installation
1.  Clone the repository:
    ```bash
    git clone https://github.com/tsingliuwin/autoclaw.git
    cd autoclaw
    ```
2.  Build (Rust 1.88 or newer; the rendering engine needs a current stable compiler):
    ```bash
    cargo build --release
    ```
    The executable is `target/release/autoclaw`. `cargo build --release --no-default-features` leaves out the rendering engine and its dependency on a newer compiler.
3.  Run the tests — they need no network, no API key and no model:
    ```bash
    cargo test
    ```

## Quick Start

1.  **Setup**: Run the interactive setup wizard to configure your API keys and integrations. The wizard runs a live connection test (failures map to the likely wrong field: 401 = key, 404 = base URL, 400 = model name) and can list the provider's models for you to pick from.
    ```bash
    autoclaw setup
    ```
    The wizard needs an interactive terminal. On Windows run it in cmd, PowerShell or Windows Terminal (not in Git Bash, whose terminal the prompts cannot read); without a terminal it says so and names the file to edit instead.
2.  **Run**: Start the agent in interactive mode.
    ```bash
    autoclaw
    ```

## Usage

### Interactive Mode
Simply run `autoclaw` to enter the chat loop.
```bash
autoclaw
> List all TypeScript files in the src folder.
```
Interactive commands: `exit` / `quit` to leave, and `/view` to open the full output of the last tool result in a pager — tool output longer than 20 lines is folded on screen and saved to `~/.autoclaw/output/`.

### Headless Mode (One-Shot)
Run a single command and exit.
```bash
autoclaw "Check disk usage and save the report to usage.txt" --no-interactive
```
The exit code reports the outcome for orchestrators: `0` completed, `1` hard failure (e.g. API error), `2` unfinished (step cap or `taskTimeoutMs` wall-clock timeout reached).

### Machine-Readable Output (--json)
Add `--json` to print one JSON event per line on stdout (run_start, tool_call, tool_result, usage, run_end). The human-facing progress output is suppressed, and anything tools print themselves goes to stderr, so stdout stays machine-readable.
```bash
autoclaw "Deploy and report" -y -n --json
```
Token usage is requested only when `AUTOCLOW_INCLUDE_USAGE=1` (or `true`) is set, because not every OpenAI-compatible provider accepts `stream_options.include_usage`; usage that a provider sends without being asked is recorded all the same.

### Batch Mode (Swarm Worker)
Feed a JSONL manifest of tasks; each task runs in a fresh, isolated agent (one task's context never leaks into another) and per-task results are written as JSONL:
```bash
autoclaw batch tasks.jsonl -y                          # results -> tasks.results.jsonl
autoclaw batch tasks.jsonl -o out.jsonl --fail-fast
```
Manifest lines are `{"id": "...", "task": "..."}` — `id` is optional (defaults to `task-N`); blank lines and `#` comments are skipped. Optional per-task overrides: `maxSteps`, `taskTimeoutMs`, `model`, `provider`. A line that is not valid JSON or has no `task` is kept as an errored task (`error` in its result line) rather than dropped, so the results file accounts for every task.

One failing task does not stop the batch (use `--fail-fast` for that). The process exits `0` when every task completed, `1` otherwise, so cron and K8s Jobs can detect bad batches. Task output stays human-readable on stdout — the results file is the machine-readable contract, with `status`, `steps`, `message`, `error` and `usage` per task. Each result line is appended the moment its task finishes, so a crashed or killed batch keeps everything that completed. Running a headless batch without `--yes` prints a warning first: with no terminal attached, every shell command — foreground or background — would be denied (file/web tools still work).

Long batches can stop and pick up where they left off, and can use local parallelism:
```bash
autoclaw batch big.jsonl -y --resume        # skip tasks already completed in the results file
autoclaw batch big.jsonl -y -c 4            # run up to 4 tasks in parallel
```
Unattempted tasks are simply absent from the results file, so `--fail-fast` followed by `--resume` is a natural retry loop. Interrupting a batch with Ctrl+C (or `SIGTERM`, or Ctrl+Break on Windows) exits with code `130` — completed results stay in the file for the next `--resume`. With `-c 2` or higher, per-task progress detail is suppressed and stdout carries only the one-line-per-task summary (anything tools print themselves still goes to stderr), so concurrent output stays readable.

Because the model endpoint is plain `OPENAI_BASE_URL`, AutoClaw also slots in as the rollout harness of agentic-RL frameworks such as [Agent Lightning](https://github.com/microsoft/agent-lightning): point the env var at the training gateway and each batch task becomes a fully tooled rollout, no code changes on either side.

AutoClaw also keeps its own prompt lean: optional tools (web search, email, group notifications, image generation) only register once their credentials are configured, and in long loops older tool results in the model context are replaced by short excerpts. Saved tool outputs in `~/.autoclaw/output/` are pruned after 7 days and the local run log is rotated once it exceeds 2 MB, so unattended swarms do not slowly fill the disk.

### Resource Use
Measured on a 16-core Windows machine with a mock model that answers at once, 200 tasks per batch (peak memory of the process; with a real model the time is the model's latency):

| Run | AutoClaw 2.0 (Rust) | AutoClaw 1.3.8 (Node) |
| --- | --- | --- |
| one headless task | 10.2 MB, 0.13 s | 161.6 MB, 1.96 s |
| 200 tasks, `-c 1` | 10.8 MB, 1.0 s | 175.5 MB, 4.5 s |
| 200 tasks, `-c 8` | 13.2 MB, 0.5 s | 174.9 MB, 3.1 s |
| 200 tasks, `-c 32` | 21.2 MB, 0.5 s | 175.0 MB, 3.4 s |

The executable is about 10 MB (minimal build, Linux) or 24 MB (with the rendering engine).

### Skills (Portable Capability Packages)
AutoClaw runs `SKILL.md` skill packages — the same format used by the WorkBuddy skill store, so one package runs both inside AutoClaw and on other platforms. The system prompt only carries a one-line manifest per skill; when a task matches, the agent reads that skill's `SKILL.md` and follows it with the normal file and shell tools. There is no privileged runtime: skill scripts pass through the same confirmation, destructive-command gate, sandbox and step caps as any other command.

Scopes (later shadows earlier on name collision): built-in skills (embedded in the executable and unpacked into `~/.autoclaw/cache/skills/`) → `~/.autoclaw/skills/` → `.autoclaw/skills/`.

```bash
autoclaw skill list                     # show discovered skills with scope and version
autoclaw skill install <zip|dir|https-url>  # install into ~/.autoclaw/skills/ (zip-slip protected)
autoclaw skill install <target> -p      # install into .autoclaw/skills/ instead (commit it to share with a team)
autoclaw skill remove <name>            # remove a user-installed skill (built-ins are protected)
autoclaw skill pack <dir>               # zip a skill dir -> <name>-skill-<version>.zip (SKILL.md at zip root)
```

Install accepts any SKILL.md-compatible package: a local directory, a local zip, or an https download URL. It tolerates third-party layout variance (SKILL.md at the zip root, a plain folder, or a `skills/<name>/` wrapper, macOS `__MACOSX`/`.DS_Store` junk) and always installs under the skill's frontmatter `name`, so discovery and the manifest stay consistent.

Three built-in skills, layered: [`code2media`](skills/code2media/SKILL.md) (Code to Media) is the universal rendering engine — inside AutoClaw it uses the built-in `autoclaw render` command, elsewhere the Node script that ships in the package; [`poster-maker`](skills/poster-maker/SKILL.md) and [`invoice-maker`](skills/invoice-maker/SKILL.md) are independently optimized scenario skills carrying platform size specs, document layout conventions and quality checklists. They need the rendering engine, so a build without it (`--no-default-features`, which is what the minimal image uses) carries no built-in skills rather than ones that could not run. The same zips publish to any SKILL.md-compatible store. Skills compose with batch mode: one manifest line like `{"id":"inv-042","task":"用 invoice-maker 技能根据 orders-042.json 生成发票 invoices/042.pdf"}` drives an isolated swarm worker through the same skill.

### Recipes
Daily ops sweep on Linux (crontab):
```cron
0 9 * * * autoclaw batch /opt/ops/daily.jsonl -y -n --resume >> /var/log/autoclaw.log 2>&1
```

Scheduled sweep on Windows (Task Scheduler):
```bash
schtasks /create /tn "AutoClaw Daily" /tr "autoclaw batch C:\ops\daily.jsonl -y -n" /sc daily /st 09:00
```

Pipeline inside one manifest — each task writes files the next task reads:
```jsonl
{"id": "sweep", "task": "检查磁盘与关键服务状态,报告写入 report/sweep.md"}
{"id": "notify", "task": "读取 report/sweep.md,用三句话总结后推送到飞书"}
```

Diagnostics on a fresh machine or in CI:
```bash
autoclaw doctor   # exit 0 = ready; exit 1 = what's missing is printed
```

### Auto-Confirm (CI/CD)
Without `-y`, every command the agent wants to run — `execute_shell_command` and `start_background_process` alike — asks for confirmation on an interactive terminal. With no terminal attached (cron, CI, pipes) the command is denied instead of hanging on a prompt nobody can answer. `-y` approves them all up front (dangerous, use with caution or in sandboxes):
```bash
autoclaw "Refactor src/index.ts to use ES modules" -y
```

### CLI Options
- `-m, --model <model>`: Specify the LLM model (default: `gpt-5.6`).
- `-P, --provider <name>`: Use a provider preset (see [Providers](#providers)).
- `-n, --no-interactive`: Exit after processing the initial query (Headless mode).
- `-y, --yes`: Auto-confirm command execution (shell commands and background starts); other tools never prompt.
- `--allow-dangerous`: Let `-y` run clearly destructive commands (rm -rf, format, shutdown, ...) that the built-in safety gate would block.
- `--json`: Emit NDJSON events on stdout (for orchestrators; use with `-n`).

### Diagnostics
`autoclaw doctor` checks everything headlessly and prints ✓/✗ per item: config files, resolved provider/baseUrl/model, API key, a live connection test, resolved shell, registered tools, discovered skills (with skipped/broken directories surfaced), and whether `agent-browser` is installed for screenshots. Exit `0` = ready, `1` = a critical item failed (the failing item is printed). Ideal for CI or a fresh machine.

### Sandbox
Command execution can be confined with `sandbox` in `setting.json` or `AUTOCLOW_SANDBOX` (vocabulary borrowed from DeepSeek Harness):
- `danger-full-access` (default): commands run unconstrained.
- `workspace-write`: commands can write only inside the current working directory and `~/.autoclaw/tmp`.
- `read-only`: commands cannot write anywhere.

The policy applies to both `execute_shell_command` and `start_background_process`. It is enforced by the operating system itself — no external program is needed:

| Platform | How the confinement works | What to know |
| --- | --- | --- |
| Linux | Landlock for the file system (kernel 5.13 or newer; on older kernels, bubblewrap when it is installed), a seccomp filter for the network and dangerous system calls, resource limits | The process limit counts everything the user runs, and is refused for root |
| Windows | A low-integrity token inside a Job Object that ends the whole process tree when AutoClaw exits | Network access cannot be blocked (`sandboxNet: false` is refused); sandboxed commands run in PowerShell or cmd, because Git Bash does not run at low integrity |
| macOS | `sandbox-exec` plus resource limits | This backend has been compiled but not yet run on a Mac |

Network access of the sandboxed commands is allowed by default and can be denied with `sandboxNet: false`. One runaway task can be stopped before it exhausts the machine with `maxMemoryMb`, `maxCpuSeconds` and `maxProcesses` (`0` or missing means unlimited). See [SAFETY.md](SAFETY.md) for what the sandbox does and does not cover.

### Providers
AutoClaw works with any OpenAI-compatible endpoint. Built-in presets fill in the base URL and a default model for you:
```bash
autoclaw -P deepseek "Check disk usage and save a report" -y -n
```
Available presets: `openai`, `deepseek`, `moonshot` (Kimi), `dashscope` (Qwen), `zhipu` (GLM), `ark` (Volcano Ark), `siliconflow`, `openrouter`, `ollama` (local). You can still override the model with `-m` or config. When `OPENAI_API_KEY` is not set, the API key is read from the provider's own env var (e.g. `DEEPSEEK_API_KEY`, `MOONSHOT_API_KEY`, `DASHSCOPE_API_KEY`, `ZHIPU_API_KEY`, `ARK_API_KEY`, `SILICONFLOW_API_KEY`, `OPENROUTER_API_KEY`).

## Configuration

AutoClaw uses a hierarchical configuration system.

**Priority Order (Highest to Lowest):**
1.  **CLI Arguments**: (e.g., `-m gpt-5.6`)
2.  **Environment Variables**: (`OPENAI_API_KEY`, `AUTOCLOW_*`, …; a `.env` file is read only from `~/.autoclaw/.env` — a `.env` in the project directory is deliberately not loaded)
3.  **Project Config**: (`./.autoclaw/setting.json` in current directory)
4.  **Global Config**: (`~/.autoclaw/setting.json`)
5.  **Provider preset**: the base URL and default model of the provider named by `-P`, `AUTOCLOW_PROVIDER` or `provider`.

### Supported Configuration Keys (JSON)
- `provider`: Provider preset name (e.g. `deepseek`).
- `apiKey`: Your OpenAI API Key.
- `baseUrl`: Custom Base URL (e.g., for DeepSeek or LocalLLM).
- `model`: Default model to use.
- `imageApiKey`, `imageBaseUrl`, `imageModel`: separate image-generation service; the key and base URL fall back to the main ones, the default model is `dall-e-3`. Request defaults: `imageSize` (`1024x1024`), `imageQuality` (`standard`), `imageStyle` (`vivid`), `imageN` (`1`).
- `includeUsage`: set `true` to request token usage from the API (opt-in; same as `AUTOCLOW_INCLUDE_USAGE`).
- `maxSteps`: Max LLM turns per task before the agent stops (default: `25`).
- `shellTimeout`: Shell command timeout in milliseconds (default: `120000`).
- `taskTimeoutMs`: Whole-task wall-clock timeout in milliseconds (off by default; aborts in-flight API calls and stops with `timeout` status).
- `sandbox`: Confine shell commands (`read-only`, `workspace-write`, `danger-full-access`; default: `danger-full-access`).
- `sandboxNet`: whether sandboxed commands may use the network (default: `true`; refused on Windows).
- `maxMemoryMb`, `maxCpuSeconds`, `maxProcesses`: limits on each command a task runs (default: unlimited; see [Sandbox](#sandbox)).
- `skillsEnabled`: Set `false` to disable the skill system (default: `true`).
- `shell`: Force a shell for `execute_shell_command` (`bash`, `powershell`, `cmd`, `sh`; default: auto-detect — Git Bash > PowerShell > cmd on Windows).
- `tavilyApiKey`: API Key for Tavily Web Search.
- `smtpHost`, `smtpPort`, `smtpUser`, `smtpPass`, `smtpFrom`: SMTP Email settings.
- `feishuWebhook` / `feishuKeyword`, `dingtalkWebhook` / `dingtalkKeyword`, `wecomWebhook` / `wecomKeyword`: notification webhooks and their security keywords.

### Project-Level Config Example
Create a file at `.autoclaw/setting.json`:
```json
{
  "model": "gpt-5.6",
  "baseUrl": "https://api.deepseek.com/v1",
  "sandbox": "workspace-write",
  "sandboxNet": false
}
```

> **⚠️ Security Warning**: If you store your `apiKey` or secrets in `.autoclaw/setting.json`, make sure to add `.autoclaw/` to your `.gitignore` file to prevent leaking secrets!

### Environment Variables
- `OPENAI_API_KEY`, `OPENAI_BASE_URL`, `OPENAI_MODEL`: main LLM settings.
- `AUTOCLOW_PROVIDER`: provider preset used when `-P` is not passed.
- `AUTOCLOW_MAX_STEPS`, `AUTOCLOW_SHELL_TIMEOUT`: reliability limits (max LLM turns per task; shell timeout in ms).
- `AUTOCLOW_TASK_TIMEOUT_MS`: whole-task wall-clock timeout in ms.
- `AUTOCLOW_SANDBOX`: confine shell commands (`read-only`, `workspace-write`, `danger-full-access`).
- `AUTOCLOW_SHELL`: force the shell for shell commands (`bash`, `powershell`, `cmd`, `sh`).
- `AUTOCLOW_INCLUDE_USAGE`: set to `1`/`true` to request token usage from the API (opt-in).
- `TAVILY_API_KEY`, `SMTP_HOST`/`SMTP_PORT`/`SMTP_USER`/`SMTP_PASS`, `FEISHU_WEBHOOK`/`FEISHU_KEYWORD`, `DINGTALK_WEBHOOK`/`DINGTALK_KEYWORD`, `WECOM_WEBHOOK`/`WECOM_KEYWORD`: tool credentials as an alternative to setup.

`sandboxNet` and the resource limits (`maxMemoryMb`, `maxCpuSeconds`, `maxProcesses`) are configuration keys only; they have no environment variable.

## Integrations

### Web Search (Tavily)
AutoClaw can search the web if you provide a Tavily API Key during setup or in config.
- **Usage**: "Search for the latest Node.js release notes."

### Web Pages
`read_website` downloads a page and extracts its article text (title and content) with a Rust port of Readability; a page without an article is returned as its visible text. It needs no browser and respects the character set the page declares.
- **Usage**: "Read https://example.com/article and summarize it in three points."

### Screenshots
`take_screenshot` captures a page through [`agent-browser`](https://agent-browser.dev): `npm install -g agent-browser`, then `agent-browser install` to download the browser. Without it the tool explains how to install it. Every screenshot runs in a session of its own (1280×720 at twice the pixel density; the full page unless asked otherwise) and closes it afterwards; the browser presents the User-Agent of a desktop Chrome. A page that never stops sending requests (a live dashboard, a chat) cannot be captured: the tool waits up to 25 seconds for the page to become quiet, then reports an error.
- **Usage**: "Take a screenshot of https://example.com and save it as home.png."

### Email (SMTP)
Configure SMTP settings to let the agent send emails.
- **Usage**: "Send an email to user@example.com with the summary of the log file."

### Notifications (Feishu/DingTalk/WeCom)
Configure webhooks to receive alerts or reports in your team chat apps.
- **Usage**: "Notify the team on Feishu that the build has finished."

### Date & Time
Built-in utility to provide the agent with the current system time, ensuring accurate handling of relative time requests.
- **Usage**: "What's the date today?" or "Remind me to check the logs next Monday."

### Deterministic Rendering (Takumi)
`render_image` turns HTML templates into precise images — PNG, JPEG, WebP or vector SVG — offline with no browser or AI model involved. `render_pdf` turns HTML templates into paged PDFs with selectable text, repeating header/footer bands, and `<span class="pageNumber">` / `<span class="totalPages">` counters. Templates are styled with inline CSS, `<style>` blocks, or Tailwind v4 utilities via the `tw` attribute (`<div tw="w-full h-full bg-blue-500">`); plain `class` attributes only match regular CSS selectors. Both tools auto-detect common system fonts (CJK included) and draw colour emoji natively through the system's emoji font; register specific font files via `font_paths`.

The same engine is available as a command, `autoclaw render`, with the arguments of the skills' render script — so scripts and CI pipelines render without Node:
```bash
autoclaw render --html card.html --width 1200 --height 630 -o card.png
autoclaw render --html report.html --pdf --title "Weekly report" -o report.pdf
```

Typical workflows — describe the job in natural language and the agent writes the templates itself:

```bash
# Blog SEO: one OG share image per post
autoclaw "Read the title and summary of every .md file in content/posts/ and render an OG share image (1200x630) for each into public/og/" -y -n

# Finance / e-commerce: invoice PDFs from an orders export, then email them out
autoclaw "Read orders.csv, render a PDF invoice for each order into invoices/ (A4, page-number footer), then email every invoice to the customer address in its row" -y

# HR / training: personalized completion certificates for an attendee list
autoclaw "Read attendees.json and render a completion certificate (1414x1000) for each attendee into certs/, numbered from AC-2026-0001" -y -n

# Ops reporting under cron/CI: deterministic output — same input produces the same PDF
autoclaw "Aggregate this week's nginx access log into a one-page A4 PDF report with a metrics table and save it as report.pdf" -y -n
```

Swarm scale via batch mode — each task renders in its own isolated agent:

```bash
cat > render-jobs.jsonl <<'EOF'
{"id": "og-001", "task": "Render an OG share image for post-001.md into public/og/001.png"}
{"id": "og-002", "task": "Render an OG share image for post-002.md into public/og/002.png"}
EOF
autoclaw batch render-jobs.jsonl -y -c 4
```

Tool choice: use `render_image` / `render_pdf` when exact text, layout and branding matter (cards, banners, badges, documents); use `generate_image` for artistic or photographic imagery. Rendering is fully offline: fonts come from the machine (or, for Latin text, from a small font built into the executable), never from a network.

Runnable examples with committed previews: [examples/render](examples/render/README.md) (OG cards, social posters, KPI cards, weekly-report PDFs, SVG badges, certificates, animations, multi-page invoices — plus a real agent one-shot run under `agent-run/`). The same capability ships as a portable [WorkBuddy skill](skills/code2media/SKILL.md) that renders HTML → image/SVG/PDF/animation on any machine: with `autoclaw render` where AutoClaw is installed, with the Node script in the skill package elsewhere.

## Docker Support

### Build & Run
The repository's `Dockerfile` builds the executable in an Alpine container and runs it on Alpine as a user without privileges; the built-in skills are inside the executable of the full variant. Two variants:

```bash
docker build -t autoclaw .                               # with the rendering engine and Chinese / emoji fonts: 138 MB
docker build --build-arg FEATURES=minimal -t autoclaw:minimal .   # rendering engine, and the built-in skills that need it, left out: 18 MB
```

The container runs headless one-shot tasks against the mounted directory:

```bash
docker run --rm -v "$PWD":/work -w /work -e OPENAI_API_KEY=sk-... autoclaw:minimal "Check disk usage and save a report" -y -n
```

Instead of environment variables, the configuration file of the host can be mounted read-only; the image gives its user an empty `~/.autoclaw`, so the file lands in a directory the user can write to (the built-in skills are unpacked next to it):
```bash
docker run --rm -v "$PWD":/work -w /work -v ~/.autoclaw/setting.json:/home/autoclaw/.autoclaw/setting.json:ro autoclaw:minimal "Check disk usage and save a report" -y -n
```

The program runs as user `autoclaw` (uid 10001), so the mounted directory must be writable by that user. `read_website` works in both images. `take_screenshot` needs `agent-browser` and a browser, which are not part of the images (the tool says how to install them); build a derived image with `npm install -g agent-browser && agent-browser install` if you need screenshots in a container. Where the downloads of the build are slow, `--build-arg ALPINE_MIRROR=<url>` and `--build-arg CRATES_MIRROR=<url>` name mirrors.

### Chinese Font Issues in Screenshots and Rendered Output
When running AutoClaw on a machine without Chinese or emoji fonts, rendered images and PDFs containing CJK text or emoji show squares ("tofu"). The full image already contains Noto Sans CJK and Noto Color Emoji. On your own machine or in a derived image, install them:

**For Debian/Ubuntu:**
```bash
apt-get update && apt-get install -y fonts-noto-cjk fonts-noto-color-emoji
```

**For Alpine Linux:**
```bash
apk add font-noto-cjk font-noto-emoji
```

## License

MIT

## Contributing

Contributions are welcome! Please feel free to submit a Pull Request.

1.  Fork the Project
2.  Create your Feature Branch (`git checkout -b feature/AmazingFeature`)
3.  Commit your Changes (`git commit -m 'Add some AmazingFeature'`)
4.  Push to the Branch (`git push origin feature/AmazingFeature`)
5.  Open a Pull Request

See [CONTRIBUTING.md](CONTRIBUTING.md) for the build, the checks a change must pass and the conventions of the code.

---
GitHub: [https://github.com/tsingliuwin/autoclaw](https://github.com/tsingliuwin/autoclaw)

## Star History

<a href="https://www.star-history.com/?repos=tsingliuwin%2Fautoclaw&type=date&legend=top-left">
 <picture>
   <source media="(prefers-color-scheme: dark)" srcset="https://api.star-history.com/chart?repos=tsingliuwin%2Fautoclaw&type=date&theme=dark&legend=top-left" />
   <source media="(prefers-color-scheme: light)" srcset="https://api.star-history.com/chart?repos=tsingliuwin%2Fautoclaw&type=date&theme=light&legend=top-left" />
   <img alt="Star History Chart" src="https://api.star-history.com/chart?repos=tsingliuwin%2Fautoclaw&type=date&legend=top-left" />
 </picture>
</a>
