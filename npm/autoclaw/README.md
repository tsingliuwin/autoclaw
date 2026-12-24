# AutoClaw (npm package)

This package installs the `autoclaw` command: the AutoClaw executable for
your platform and a small launcher that runs it. AutoClaw itself is a
self-contained program written in Rust; Node is needed to install this
package and to start the command, not by the program itself.

```bash
npm install -g autoclaw
autoclaw setup
```

The executable for a platform comes with the matching optional dependency
(`autoclaw-linux-x64`, `autoclaw-darwin-arm64`, `autoclaw-windows-x64`, …).
When your package manager skips optional dependencies, install it with
`--include=optional`, or download the executable from the releases page and
point the launcher at it with `AUTOCLAW_BINARY`.

Builds are provided for Linux (x64, arm64), macOS (x64, arm64) and Windows
(x64). On another platform, build from the sources with
`cargo build --release` and set `AUTOCLAW_BINARY` to the resulting
executable.

See the project README for the configuration, the commands and the
`Dockerfile` for use in containers.
