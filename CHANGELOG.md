# Changelog

## 2.0.0 (2026-12-24)

AutoClaw 2.0 is the same program written in Rust: one executable of about 10 MB without the rendering engine, which runs a batch of 200 tasks in 10–20 MB of memory where 1.3.8 needed about 175 MB. The commands, arguments, configuration keys, environment variables, exit codes, the names of the 16 tools and their result texts are those of 1.3.8; this entry lists what is new and what deliberately differs. The TypeScript program of 1.x is preserved on the branch `typescript-v1`.

### Added
- Native sandboxes on all three platforms. Linux uses Landlock, seccomp and resource limits (bubblewrap only on kernels without Landlock); Windows, which had no sandbox before, uses a low-integrity token and a Job Object; macOS keeps `sandbox-exec`. The macOS backend has not yet been run on a Mac.
- New settings: `sandboxNet`, `maxMemoryMb`, `maxCpuSeconds`, `maxProcesses`. They are configuration keys only.
- `autoclaw render` and `autoclaw render-series`: the skills' render scripts as commands of the executable, so rendering needs no Node — same arguments, same `OK …` output.
- SIGTERM on Unix and Ctrl+Break on Windows end a run the same way Ctrl+C does.
- Two container images from one `Dockerfile`: the full one with the rendering engine and the CJK and emoji fonts, and a minimal one without them; an npm launcher with one package per platform; `install.sh`, which installs a release archive after checking its SHA-256.
- The three built-in skills are embedded in the executable and follow it into every image and package (code2media 1.3.1, poster-maker 1.2.2, invoice-maker 1.1.1; they name `autoclaw render` first). They all end in a rendering, so the build without the `render` feature embeds none of them: nothing built in is unusable in the build that carries it.

### Changed
- The program is re-implemented in Rust: configuration, provider presets, the streaming client, the task loop, the shell layer, batch mode, skills, rendering, the setup wizard, the doctor and the conversation loop follow the behaviour of 1.3.8. Measured on a 16-core machine against a mock model, 200 tasks take 10.8 MB at concurrency 1 and 21.2 MB at 32 (1.3.8: about 175 MB); one headless task takes 10.2 MB and starts in 0.13 s. The minimum compiler for the minimal build is Rust 1.88; the rendering engine needs a current stable compiler.
- The core runtime (configuration, provider presets, the streaming client, the task loop, the shell layer and the base tools) follows 1.3.8. Deliberate differences: `-n` without a task prints an error and exits `1`, where 1.3.8 fell into the conversation loop and waited; only `--no-interactive` is accepted, where the `-n, --no-interactive` of 1.3.8 also took `--interactive`; the warning about an unknown provider goes to stderr, so stdout stays parseable with `--json`; the `local` time of `get_current_datetime` is `YYYY-MM-DD HH:MM:SS` (1.3.8: the format of the system's locale); the system prompt says "AutoClaw Version" where 1.3.8 said "Node.js Version"; and a request to a loopback address — a local model endpoint, a local service called by a tool — never goes through the proxy environment variables. Files that rendering and `skill pack` write are not byte-identical to those of 1.3.8 (the Rust engine, the program's own zip writer); they open the same.
- Batch mode is re-implemented with the same manifest, results file, options (`-o`, `--fail-fast`, `--resume`, `-c`) and exit codes as 1.3.8, and is now covered end to end: the real executable runs against a mock model endpoint, including the interrupt exit code `130` and fail-fast on the command line, which 1.3.8 did not test.
- Two corrections to batch mode, kept on purpose: the summary line's total now counts the tasks in the manifest (1.3.8 counted resumed tasks twice), and the default results file replaces only the file name's extension, so a manifest in a directory whose name contains a dot (`releases/1.2/tasks`) gets `releases/1.2/tasks.results.jsonl` instead of `releases/1.results.jsonl`.
- The skill system is re-implemented: `skill list`, `install`, `remove` and `pack` keep the rules of 1.3.8 (three scopes with shadowing, safe skill names, validation of every zip entry before anything is written), and the system prompt lists the installed skills one line each. The three built-in skills are embedded in the executable and unpacked into `~/.autoclaw/cache/skills/` when first needed, so a bare executable finds them without a source tree.
- Rendering is re-implemented on the Rust engine: `render_image` and `render_pdf` keep their names, arguments and result text, and two new commands run the skills' render scripts from the executable itself — `autoclaw render` (image, SVG, animation or PDF; the arguments and the `OK …` output of `render.mjs`) and `autoclaw render-series` (the poster-maker's series script) — so rendering no longer needs Node. The engine loads no fonts of its own, so the executable carries a small built-in Latin font (Geist, SIL OFL) as the last resort; the common system fonts are detected and registered first as before, and colour emoji and CJK text render natively through them. Two deliberate differences: a canvas over 32768 px on a side or 128 million pixels in total is refused instead of exhausting the machine's memory, and a font file that is not a font is reported as skipped instead of failing every render that uses it. The three skills' documents now name `autoclaw render` first (code2media 1.3.1, poster-maker 1.2.2, invoice-maker 1.1.1).
- The remaining tools are re-implemented with the names, arguments and result text of 1.3.8: `web_search` (Tavily), `send_notification` (Feishu, DingTalk and WeCom webhooks, with the security keyword added when the text lacks it), `send_email` (SMTP through `lettre` instead of Nodemailer: STARTTLS when the server offers it, implicit TLS on port 465, attachments by file path), `generate_image` (text to image, variations and edits against an OpenAI-compatible image API), `optimize_prompt` and the three background-process tools, whose starts pass the same destructive-command, sandbox and confirmation gates as `execute_shell_command`. `optimize_prompt` and `generate_image` use the key, address and model the program actually resolved, which fixes 1.3.8 reporting a missing key when it came from the environment. Three deliberate differences: a network failure is reported by its cause without the address (a webhook address carries its token); a request to a loopback address never goes through a proxy; and an image answer that carries the image inline (base64) is accepted, where 1.3.8 only handled URLs. All of these tools are tested against servers the test suite starts itself, so no test needs the network, an API key or a mail server.
- The two web tools are re-implemented without Playwright. `read_website` keeps its name, arguments and result text (`Title: … Content: …`, or the page's raw text when it has no article) and now downloads the page and extracts the article with a Rust port of Readability, so it needs no browser and works in every container — in 1.3.8 it needed Playwright's browser, which the Docker image did not include. Deliberate differences: the page is decoded by the charset of the response or of its `<meta>` tag (many Chinese sites declare it there only); a page over 10 MB is refused; the raw-text fallback puts each block on its own line and says "(truncated)" only when the text was actually cut. `take_screenshot` keeps its name, arguments and result text and hands the page to [agent-browser](https://agent-browser.dev) (Vercel's open-source browser tool for agents); AutoClaw itself contains no browser, and when the tool is not installed the result says how to install it (`npm install -g agent-browser`, then `agent-browser install`). Each screenshot runs in a session of its own — 1280×720 at twice the density, the full page unless `fullPage` is false, one second of waiting unless `waitTime` says otherwise — and closes that session afterwards, so it does not touch sessions of the user's own; the browser presents the User-Agent of 1.3.8, that of a desktop Chrome. Deliberate differences: the browser's language and time zone are those of the system (1.3.8 fixed the language to `zh-CN`); a page that never stops sending requests fails after 25 seconds (1.3.8: 30); `waitTime: 0` means no wait (1.3.8 read 0 as the default of one second); the tool no longer installs fonts on Linux with `apk` or `apt-get` from inside a task (an image that takes screenshots needs CJK and colour-emoji fonts installed); a command that reports success without writing the file is an error, not a success.
- `autoclaw setup` and `autoclaw doctor` are re-implemented. The wizard asks the same questions in the same order (provider, key / address / model with the provider's model catalog, a live connection test with retry / re-enter / save anyway, then image, mail, search and group bots) and writes the same keys. Deliberate differences: the keys of the configuration file that the wizard does not manage are kept (1.3.8 overwrote the file and dropped them); without an interactive terminal the wizard says so, names the file to edit and exits `1` instead of waiting for input that never comes. The doctor keeps its checks and its exit codes (`0` ready, `1` a critical check failed); its browser check now looks for `agent-browser` instead of Playwright, and it counts the tools as the agent registers them, so a key that comes from the environment registers the tools that need one.
- The conversation loop keeps `exit` / `quit` and `/view`, which opens the last saved tool output in a pager (`more` on Windows, `$PAGER` or `less -R` elsewhere), and still offers the setup wizard when no API key is configured.
- Packaging follows the Rust program. The Docker image is one executable linked against musl on Alpine, run by a user without privileges, with the built-in skills inside the executable and the licence notices in `/usr/share/autoclaw`; `--build-arg FEATURES=minimal` leaves out the rendering engine, the CJK and emoji fonts and the built-in skills, which need it (18 MB instead of 138 MB), and `ALPINE_MIRROR` / `CRATES_MIRROR` name mirrors for slow networks. The npm package becomes a launcher plus one package per platform (`autoclaw-linux-x64`, `autoclaw-darwin-arm64`, `autoclaw-windows-x64`, …) that holds the executable — the package of the Windows build is `autoclaw-windows-x64`, since npm refused `autoclaw-win32-x64` as a package name; Node is needed to install the package and to start the command, which is a small launcher — the executable itself needs none. `install.sh` installs a release archive after checking its SHA-256, and `install.bat` installs the npm package. The minimal build needs Rust 1.88 (its dependencies `encoding_rs` and the ICU crates require it); the rendering engine needs a current stable compiler.
- The doctor counts the tools as the agent registers them, so a key that comes from the environment registers the tools that need one, and its browser check looks for `agent-browser`.

### Fixed
- **Background starts pass the command gates**: `start_background_process` skipped the confirmation step, so an unattended run without `--yes` could still launch commands in the background while `execute_shell_command` was denied. Foreground shell and background starts now share one gate implementation (`destructive_command_refusal` / `confirm_command_run` in `src/tools/core.rs`): without `--yes` a start asks on an attached terminal and is denied without one, and `--allow-dangerous` now applies to background starts as well (it was ignored there before).
- `optimize_prompt` and `generate_image` use the key, address and model the program actually resolved; 1.3.8 reported a missing key when it came from the environment.
- The setup wizard keeps the configuration keys it does not manage; 1.3.8 overwrote the file and dropped them.
- `start_background_process` and every tool that reports a network failure no longer print the address of a webhook, which carries its token.

### Removed
- The Node.js and TypeScript implementation and the dependency on a Node runtime; the branch `typescript-v1` keeps it.
- Playwright. `read_website` downloads and extracts the page without a browser; `take_screenshot` uses `agent-browser`, which is installed separately and is not part of the images.
- The screenshot tool no longer installs fonts with `apk` or `apt-get` from inside a task; the full image contains the fonts.

## 1.3.8 (2026-10-10)

### Added
- **Headless batch warning**: a batch started without `--yes` and without a terminal warns up front that every shell command will be denied.
- **`autoclaw doctor` Skills check**: discovered skill count plus skipped/broken skill directories, surfaced headlessly.
- **`skill install -p/--project`**: installs into `.autoclaw/skills/` so project skills can be committed and shared with a team.
- **Skills manifest cache**: the system-prompt skill manifest is built once per process instead of rescanning every skill directory for each agent in a large batch; install/remove invalidate it.
- **Run artifact retention**: `~/.autoclaw/output` is pruned after 7 days and `~/.autoclaw/logs/runs.jsonl` is rotated once it exceeds 2 MB, so unattended swarms do not fill the disk.
- Skills: code2media 1.3.0, poster-maker 1.2.0, invoice-maker 1.1.0 — pre-flight lint warnings for Tailwind utilities typed into `class` and for CJK text with no CJK font registered, the flex-shrink column-compression trap documented in the syntax guide, and a poster-maker social-post-series scenario (render-series script plus templates).

### Changed
- **Monotonic-clock deadlines**: task deadlines, start time and duration use `performance.now()`, so NTP corrections or manual clock changes can no longer stretch or cut an unattended batch's timeouts.
- **Retry hardening**: 409 is now retryable, backoff is capped at 30s and jittered ±25%, so concurrent agents hitting a shared 429 do not retry in lockstep.
- **Batch output at concurrency > 1**: per-task progress detail is suppressed and stdout keeps only the one-line-per-task summary; `runToolQuietly` is reference-counted so concurrent agents cannot clobber each other's console redirect.
- Command dispatch moved to `parseAsync` at the end of `index.ts`: async action failures reach the Fatal Error handler instead of becoming unhandled rejections.
- AGENTS.md gains an explicit Concurrency Model section; README (en/zh) documents AutoClaw as a rollout harness for agentic-RL frameworks such as Agent Lightning.

### Fixed
- **Batch results are persisted incrementally**: each result line is appended the moment its task finishes, so a crashed or killed batch keeps completed work and `--resume` has a real checkpoint (previously everything was written once at the end and lost on interrupt).
- **Batch interrupt exit code**: Ctrl+C during a batch exits `130` instead of reporting success to orchestrators.
- **NaN caps guard**: `maxSteps` / `taskTimeoutMs` values that parse to `NaN` fall back to the defaults instead of silently disabling both caps.

## 1.3.7 (2026-09-06)

### Added
- **poster-maker scenario playbook** (skill v1.1.0): `references/scenario-playbook.md` — layout formula families, a per-scenario composition/color/focal-point matrix, information hierarchy and pitfalls across promo, event, recruitment, festival, food, knowledge, formal and brand scenarios, platform cover rules and text-over-image techniques. `SKILL.md` gains a scenario quick-reference table, fixes the Xiaohongshu cover to 3:4 1080x1440 and adds the ≤3-colors and grouping-gap rules to the quality checklist.
- **Skill zips tracked in-repo** as downloadable store artifacts, named after the skill version (`<name>-skill-<version>.zip`).

### Changed
- **Skill zip layout flattened**: `SKILL.md` sits at the zip root, with no wrapper directories.
- **Skill descriptions rewritten**: scenario-led triggers with no overlap between skills, Chinese trigger words front-loaded, and the skill manifest entry raised to 400 characters.
- poster-maker v1.1.1: the quality checklist gains a self-check for Tailwind utilities typed into `class`, which the renderer silently drops.
- code2media v1.2.2: description quoted so it passes strict-YAML upload validation.

### Security
- `nodemailer` 9.1.1 (8.0.6 had 4 HIGH advisories, including GHSA-p6gq-j5cr-w38f) and `undici` 7.29.0 (the 7.0.0–7.28.0 range carried 12 HIGH advisories); `npm audit` reported 0 vulnerabilities after the bump.

## 1.3.6 (2026-09-03)

### Added
- **Deterministic rendering tools** `render_image` / `render_pdf`: HTML + Tailwind templates rendered into PNG/JPEG/WebP/SVG, animations (animated WebP/GIF/APNG) and paged PDFs — fully offline through the Takumi engine, with no browser and no AI model.
- **Skill system**: `SKILL.md` skill packages (WorkBuddy-store compatible) discovered across builtin / user / project scopes, a one-line-per-skill manifest in the system prompt, and a `skill list / install / remove / pack` CLI with zip-slip protection and https install.
- **Three built-in skills**: `code2media` (universal rendering engine), `poster-maker` and `invoice-maker` (scenario-optimized with platform size specs, layout conventions and quality checklists).
- **`examples/render`**: nine runnable cases with committed previews and a real agent one-shot run.
- Bilingual README sections for rendering, skills and batch recipes.

## 1.3.5 (2026-09-01)

### Added
- **Sandbox modes** for command execution (vocabulary from DeepSeek Harness): `read-only` / `workspace-write` / `danger-full-access` via `config.sandbox` / `AUTOCLOW_SANDBOX`. Backends: bubblewrap on Linux, sandbox-exec on macOS; **Windows has no backend yet and non-default modes fail closed** (the Windows restricted-token rung is planned, following dsh's decision note). Applied to both `execute_shell_command` and background starts.
- **Repeat-call reminders** (idea from DeepSeek Harness's repeat-tool-reminder): identical consecutive tool calls (name + canonicalized arguments) get an escalating note in the tool result — gentle at the 3rd repeat, detailed with argument preview at the 5th — so the model changes approach early instead of burning turns until the step cap.
- **Background process tools**: `start_background_process` (runs a long-lived command detached, output to a log file), `check_background_process` (status + log tail) and `stop_background_process` (tree kill). The destructive-command safety gate applies to background starts too.
- **Safety notice** (`SAFETY.md`, en/zh): what AutoClaw can do, what each guardrail does and does not do, and responsible-use guidance.

### Changed
- **Shell layer no longer loads the bash profile**: measured on a real Windows machine, `bash -l` cost ~511ms per command vs 48ms with `--noprofile --norc`. Git's `usr/bin`/`mingw64/bin` are prepended to the child PATH at spawn time instead, so Unix tools still resolve; median per-command time dropped from ~600ms to ~135ms on the dev machine. Applies to foreground and background execution.

## 1.3.4 (2026-09-01)

### Added
- **Sensitive-path guard for file tools**: `read_file`/`write_file` refuse AutoClaw's own `setting.json` (global and project), `~/.autoclaw/.env`, and any `.env*` file unless `--allow-dangerous` — an unattended agent reads web pages and repos, and a prompt injection must not end up reading the local API keys to exfiltrate them.
- **Run history**: every agent run appends a best-effort JSONL line to `~/.autoclaw/logs/runs.jsonl` (time, model, task excerpt, status, steps, error, usage, duration) for post-hoc debugging of unattended batches.
- **Task wall-clock timeout**: `config.taskTimeoutMs` / `AUTOCLOW_TASK_TIMEOUT_MS` / per-task `taskTimeoutMs` in batch manifests bound the whole task (aborting in-flight API calls, new `timeout` status mapped to exit 2 like `max_steps`).

## 1.3.3 (2026-09-01)

### Added
- **`autoclaw doctor`**: headless self-diagnosis — config files, resolved provider/baseUrl/model, API key, a live connection test, resolved shell, registered tools, and playwright browser status; ✓/✗ output and an exit code (0 ready / 1 critical failure). `resolveRuntime` gained an interactive flag so doctor reports a missing key instead of prompting.
- **Safety gate for destructive shell commands**: even with `--yes`, patterns like `rm -rf`, `rd/del /s`, `Remove-Item -Recurse -Force`, `format`/`diskpart`/`mkfs`, `dd of=`, block-device writes, `shutdown`/`reboot`, and `reg delete` are refused with a message the model can act on. `--allow-dangerous` is the explicit override. Protects unattended runs against destructive instructions reaching the shell (e.g. via prompt injection).
- **Provider presets `ark` (Volcano Ark)** and **`siliconflow` (SiliconFlow)**, with `ARK_API_KEY` / `SILICONFLOW_API_KEY` env fallbacks.
- **README recipes**: Linux cron and Windows Task Scheduler sweeps, manifest-internal pipelines, and `autoclaw doctor` for CI.

## 1.3.2 (2026-09-01)

### Added
- **Setup wizard hardening**: live connection test with actionable error mapping (401 = API key, 404 = base URL, 400 = model name; retry / re-enter / save-anyway loop), model selection from the provider's own `/models` catalog when available, and a saved-config summary line.
- **Shell execution layer** (`src/shell.ts`): resolves a concrete shell (Git Bash > PowerShell > cmd on Windows; `config.shell` / `AUTOCLOW_SHELL` override) and drives it via spawn with explicit argv — no more cmd.exe-by-default. Timeouts kill the whole process tree (`taskkill /T /F`), output is decoded as UTF-8 with GBK fallback, and `maxBuffer` overflow truncates instead of throwing.
- **On-demand tool registration**: optional tools (email, search, group notify, image, prompt optimizer — and browser/screenshot when playwright is missing) are dropped from the tool definitions and the system prompt until their credentials exist, cutting per-turn prompt overhead.
- **Tool-result trimming**: in long loops, tool results older than the last three are replaced in history by a bounded excerpt with a re-run hint; large outputs stay on disk via `/view`.
- **Batch `--resume`**: skips tasks already `completed` in the results file and carries their results over — `--fail-fast` then `--resume` forms a natural retry loop.
- **Batch `-c/--concurrency <n>`**: run up to N tasks in parallel (default: 1, sequential).
- Performance budget suite runs as part of `npm test`: 1MB file write/read, 50k-line truncation, 1MB decode, and shell spawn each must finish under loose CI-safe latency ceilings.

### Changed
- **Shell layer no longer loads the bash profile**: measured on a real Windows machine, `bash -l` cost ~511ms per command vs 48ms with `--noprofile --norc` — a 16-turn task running 10 shell commands wasted ~4.6s. Git's `usr/bin`/`mingw64/bin` are now prepended to the child PATH at spawn time, so Unix tools still resolve at ~135ms median per command (was ~600ms). Applied to foreground and background execution.
- **Per-tool hardening**: `read_file` caps reads at 1MB with a truncation notice and refuses binary files (NUL detection) instead of returning mojibake; all outbound HTTP calls (web search, group notify, image download, setup connection test / model catalog) now time out (15–120s) instead of hanging forever; nodemailer uses explicit connection/greeting/socket timeouts.

### Fixed
- **Setup wizard crashed on the first question** since 1.2.0: the provider selector used inquirer's removed `list` prompt type under inquirer v13; now uses `select`.

## 1.3.1 (2026-09-01)

### Added
- **Batch mode** (`autoclaw batch <manifest.jsonl>`): run a JSONL task list sequentially, each task in a fresh isolated agent; per-task results (`status`, `steps`, `message`, `error`, `usage`) written to a JSONL file (`-o`, default `<manifest>.results.jsonl`). Continue-on-error with `--fail-fast` opt-in; process exits `0` only when every task completed. Optional per-task `maxSteps` / `model` / `provider` overrides.
- Coverage tooling (`npm run coverage`) and spawn-based CLI end-to-end tests against a local mock LLM endpoint.

### Changed
- System prompt now describes the actual shell per platform (on Windows: cmd.exe semantics — `&&` only, no `$()` substitution, no `mkdir -p`, GBK output; prefer `powershell -Command`) — cuts trial-and-error turns when automating Windows machines.

## 1.2.0 (2026-09-01)

### Added
- **Reliability hardening** for unattended runs: max-step cap per task (`maxSteps` / `AUTOCLOW_MAX_STEPS`, default 25), API retries with exponential backoff on transient failures (429/408/5xx, network errors), shell command timeout (`shellTimeout` / `AUTOCLOW_SHELL_TIMEOUT`, default 120s), 10MB shell output buffer, and tool-output truncation (2000 lines / 50KB) before results enter the model context (full output is saved to `~/.autoclaw/output/` for `/view`).
- **Headless contract**: `agent.chat()` returns a structured result; headless runs now exit `0` (completed), `1` (hard failure), or `2` (step cap reached). New `--json` flag emits NDJSON events (`run_start`, `tool_call`, `tool_result`, `usage`, `run_end`) on stdout and moves all human/tool output to stderr.
- **Opt-in token usage**: set `AUTOCLOW_INCLUDE_USAGE=1` to request usage via `stream_options.include_usage`.
- **Provider presets**: `-P/--provider`, `AUTOCLOW_PROVIDER` or `config.provider` for `openai`, `deepseek`, `moonshot` (Kimi), `dashscope` (Qwen), `zhipu` (GLM), `openrouter`, `ollama` — pure data, no extra dependencies. Setup wizard now starts with a provider picker.
- **Dockerfile** (multi-stage, node:22-alpine, browser downloads skipped) and `.dockerignore`.
- **CI**: GitHub Actions workflow running build + tests on main and PRs.
- **Test suite**: Vitest with unit tests for the agent loop and all tool modules (57 tests); `npm test` / `npm run test:watch`.
- Malformed tool-call arguments are fed back to the model as a tool error instead of crashing the turn; shell execution is denied with an actionable hint when confirmation is required but no TTY is attached; system prompt now sets `GIT_TERMINAL_PROMPT=0`.
- `AGENTS.md` (replaces GEMINI.md) describing structure and conventions for coding agents.

### Changed
- Default models updated to current flagships: `gpt-5.6`, `deepseek-v4-pro`, `kimi-k3`, `qwen3.8-max`, `glm-5`, `openai/gpt-5.6`, `qwen3` (ollama).
- README (English & Chinese) aligned with actual behavior: web tools require Playwright browsers, provider presets, `--json`, exit codes, env-var reference, Docker build & run instructions.
- CONTRIBUTING.md now requires `npm test` in addition to `npm run build`.

### Fixed
- `SMTP_USER` environment variable was read under a mixed-case name (`SMTP_User`) and never matched on case-sensitive platforms.
- Tool results are truncated before entering the model context (previously only the terminal display was folded).
- Test files no longer compile into `dist/`.
