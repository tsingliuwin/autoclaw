#!/usr/bin/env node
'use strict';

// The `autoclaw` command of the npm package: a thin launcher that runs the
// executable built for this platform, which the matching optional
// dependency installed next to this package. Everything — arguments,
// standard input and output, the exit code — is the program's own.

const { spawnSync } = require('node:child_process');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');

// The suffix of the npm package built for each platform, which the launcher
// names as `os.platform()` and `os.arch()` do. The package of the Windows
// build is `autoclaw-windows-x64`: npm refused `autoclaw-win32-x64` as the
// name of a new package ("Package name triggered spam detection", on
// 24 December 2026) and took the four other names.
const PACKAGES = {
  'linux-x64': 'linux-x64',
  'linux-arm64': 'linux-arm64',
  'darwin-x64': 'darwin-x64',
  'darwin-arm64': 'darwin-arm64',
  'win32-x64': 'windows-x64',
};

// The exit status is left in `process.exitCode` rather than passed to
// `process.exit`: a message written just before the end must be flushed
// first, which on Windows is not guaranteed otherwise.
function fail(message) {
  console.error(`AutoClaw: ${message}`);
  process.exitCode = 1;
}

function executableOf(platform) {
  const suffix = PACKAGES[platform];
  if (!suffix) {
    fail(
      `there is no build for ${platform}. ` +
        'The builds are for Linux and macOS on x64 and arm64, and Windows on x64; ' +
        'see the README for building from source.'
    );
    return null;
  }
  const executable = path.join(
    packageDirectory(`autoclaw-${suffix}`),
    platform.startsWith('win32-') ? 'autoclaw.exe' : 'autoclaw'
  );
  if (!fs.existsSync(executable)) {
    fail(
      `the executable for ${suffix} is not installed. ` +
        'Reinstall with npm, making sure optional dependencies are included ' +
        '(npm install autoclaw --include=optional): the platform package is ' +
        'an optional dependency that package managers may skip. ' +
        'Or set AUTOCLAW_BINARY to an executable built from the sources.'
    );
    return null;
  }
  return executable;
}

// The directory of an installed package; the package is resolved from this
// file, so monorepos and pnpm's layout work as well as a plain install.
function packageDirectory(name) {
  try {
    return path.dirname(require.resolve(`${name}/package.json`));
  } catch {
    return path.join(__dirname, '..', '..', name);
  }
}

function run(executable) {
  const result = spawnSync(executable, process.argv.slice(2), { stdio: 'inherit' });
  if (result.error) {
    fail(`cannot start ${executable}: ${result.error.message}`);
    return;
  }
  // A run ended by a signal reports 128 + the signal number, as a shell
  // would. AutoClaw handles interrupts itself and exits with its own code;
  // this is for a run that was killed from outside.
  const SIGNALS = { SIGHUP: 1, SIGINT: 2, SIGQUIT: 3, SIGKILL: 9, SIGTERM: 15 };
  process.exitCode =
    result.status === null ? 128 + (SIGNALS[result.signal] ?? 0) : result.status;
}

function main() {
  // An executable outside the npm packages, for a local build.
  const executable = process.env.AUTOCLAW_BINARY || executableOf(`${os.platform()}-${os.arch()}`);
  if (executable) {
    run(executable);
  }
}

main();
