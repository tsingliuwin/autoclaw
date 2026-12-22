# Contributing to AutoClaw 🦞

Thank you for your interest in contributing to AutoClaw! We welcome contributions from everyone.

## Getting Started

1.  **Fork the repository**: Click the "Fork" button on GitHub (or Gitee).
2.  **Clone your fork**:
    ```bash
    git clone https://github.com/YOUR_USERNAME/autoclaw.git
    cd autoclaw
    ```
3.  **Build and test**: AutoClaw is a Rust program with no other build
    dependency. Rust 1.88 or newer builds everything except the rendering
    engine; the engine (the `render` feature, on by default) needs a current
    stable compiler.
    ```bash
    cargo build            # the full program, with the rendering engine
    cargo build --no-default-features   # the minimal build
    cargo test             # no network, API key or model needed
    ```
4.  **Create a branch**:
    ```bash
    git checkout -b feature/my-new-feature
    ```

## Development Guidelines

- **Code style**: Run `cargo fmt --all` and `cargo clippy --all-targets -- -D warnings` before committing; both must be clean with and without the `render` feature (add `--no-default-features`). The module layout and the conventions of the rewrite are described in [AGENTS.md](AGENTS.md).
- **Behaviour**: The commands, arguments, configuration keys, exit codes, tool names and result texts are the program's contract with the people and systems that use it. Keep them stable; when a change is deliberate, describe it under `Unreleased` in `CHANGELOG.md`.
- **Dependencies**: AutoClaw is built to be small. Add a dependency only when the task needs it, and keep the minimal build (`--no-default-features`) in mind.
- **Testing**: Every test must pass without network access or API keys. External services (model endpoints, HTTP servers, SMTP) are mocked by servers the test suite starts on the loopback interface; see `src/testsupport.rs` and the `tests/` directory for the pattern. A tool that launches a model-supplied command goes through the shared gates in `src/tools/core.rs`.
- **Documentation**: `README.md` and `README.zh-CN.md` must describe what the code actually does. When behaviour changes, update both (they mirror each other), `SAFETY.md` / `SAFETY.zh-CN.md` when the safety story is concerned, and add an entry under `Unreleased` in `CHANGELOG.md`.
- **Commit Messages**: Write clear, descriptive commit messages. Conventional Commits style (e.g., `feat: add new tool`, `fix: correct typo in README`) is appreciated but not enforced.

## Submitting a Pull Request

1.  Push your changes to your fork:
    ```bash
    git push origin feature/my-new-feature
    ```
2.  Go to the [original repository](https://github.com/tsingliuwin/autoclaw) and click "New Pull Request".
3.  Describe your changes clearly. What problem does it solve? Why is this change necessary?
4.  Wait for review! We will review your PR as soon as possible.

## Reporting Bugs

If you find a bug, please open an issue on GitHub with:
- A clear description of the bug.
- Steps to reproduce.
- Expected behavior.
- Logs if applicable (`~/.autoclaw/logs/runs.jsonl` records every run). Remove API keys and tokens before posting.

## Feature Requests

Have an idea for a new feature? Open an issue with the "enhancement" label and let's discuss it!

---
Thank you for helping make AutoClaw better!
