'use strict';

// The launcher of the npm package, tested with the platform packages
// replaced by stand-ins: the executable is found next to the package, the
// arguments and the exit code are passed through, and a missing build is
// reported in words. Run with `npm test` in this directory.

const { test } = require('node:test');
const assert = require('node:assert/strict');
const { execFileSync, spawnSync } = require('node:child_process');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');

const launcher = path.join(__dirname, '..', 'bin', 'autoclaw.js');
const platform = `${os.platform()}-${os.arch()}`;

function temporary(fn) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'autoclaw-npm-'));
  try {
    return fn(dir);
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
}

// A stand-in executable that prints its arguments one per line and exits
// with the number given as AUTOCLAW_EXIT. It is made executable, as a
// platform package's binary is, so that it also runs on Linux and macOS.
function fakeExecutable(dir) {
  const script = path.join(dir, 'fake.js');
  fs.writeFileSync(
    script,
    [
      '#!/usr/bin/env node',
      'for (const argument of process.argv.slice(2)) console.log(argument);',
      'process.exit(Number(process.env.AUTOCLAW_EXIT || 0));',
      '',
    ].join('\n'),
    { mode: 0o755 }
  );
  return script;
}

// A platform package holding that stand-in, placed as an install places
// it — in a `node_modules` directory, here one named by NODE_PATH because
// the package itself is not installed.
function fakePackage(dir, name, executable) {
  const pkg = path.join(dir, 'node_modules', name);
  fs.mkdirSync(pkg, { recursive: true });
  fs.writeFileSync(
    path.join(pkg, 'package.json'),
    JSON.stringify({ name, version: '0.0.0', main: 'index.js' })
  );
  fs.writeFileSync(path.join(pkg, 'index.js'), '');
  const binary = path.join(pkg, 'autoclaw');
  fs.copyFileSync(executable, binary);
  fs.chmodSync(binary, 0o755);
}

function launch(args, env) {
  return spawnSync(process.execPath, [launcher, ...args], {
    encoding: 'utf8',
    env: { ...process.env, ...env },
  });
}

test('runs the executable of this platform with the arguments', { skip: os.platform() === 'win32' }, () => {
  temporary((dir) => {
    fakePackage(dir, `autoclaw-${platform}`, fakeExecutable(dir));
    const result = launch(['doctor', '--help', 'a b'], { NODE_PATH: path.join(dir, 'node_modules') });
    assert.equal(result.status, 0, result.stderr);
    assert.deepEqual(result.stdout.split('\n').filter(Boolean), ['doctor', '--help', 'a b']);
  });
});

test('passes the exit code on', { skip: os.platform() === 'win32' }, () => {
  temporary((dir) => {
    fakePackage(dir, `autoclaw-${platform}`, fakeExecutable(dir));
    const result = launch([], { NODE_PATH: path.join(dir, 'node_modules'), AUTOCLAW_EXIT: '130' });
    assert.equal(result.status, 130, result.stderr);
  });
});

test('AUTOCLAW_BINARY names the executable directly', { skip: os.platform() === 'win32' }, () => {
  temporary((dir) => {
    const result = launch(['one'], { AUTOCLAW_BINARY: fakeExecutable(dir) });
    assert.equal(result.status, 0, result.stderr);
    assert.equal(result.stdout.trim(), 'one');
  });
});

test('says when the executable is not installed', () => {
  temporary((dir) => {
    // No platform package on the search path at all.
    const result = launch([], { NODE_PATH: path.join(dir, 'node_modules') });
    assert.equal(result.status, 1);
    assert.match(result.stderr, /the executable for .* is not installed/);
    assert.match(result.stderr, /--include=optional/);
  });
});

test('says when a file named as the executable does not run', () => {
  temporary((dir) => {
    const result = launch([], { AUTOCLAW_BINARY: path.join(dir, 'missing') });
    assert.equal(result.status, 1);
    assert.match(result.stderr, /cannot start/);
  });
});

test('the package manifest lists a build for every platform the launcher knows', () => {
  const manifest = require('../package.json');
  // Each platform with the suffix of its package in the launcher.
  const known = /'((?:linux|darwin|win32)-(?:x64|arm64))': '([a-z0-9-]+)'/g;
  const source = fs.readFileSync(launcher, 'utf8');
  const listed = [...source.matchAll(known)].map((match) => `autoclaw-${match[2]}`).sort();
  assert.deepEqual(Object.keys(manifest.optionalDependencies).sort(), listed);
  for (const name of listed) {
    assert.equal(manifest.optionalDependencies[name], manifest.version);
  }
});

test('the launcher file itself is valid JavaScript', () => {
  execFileSync(process.execPath, ['--check', launcher]);
});
