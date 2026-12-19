import { spawnSync } from 'node:child_process';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { unitRetryWarrantsRetry } from './verify-retry-policy.mjs';

const appRoot = join(dirname(fileURLToPath(import.meta.url)), '..');
const rustRoot = join(appRoot, 'src-tauri');
const npm = process.platform === 'win32' ? 'npm.cmd' : 'npm';
const npmCli = process.env.npm_execpath ?? join(dirname(process.execPath), 'node_modules', 'npm', 'bin', 'npm-cli.js');
const tauriCli = join(appRoot, 'node_modules', '@tauri-apps', 'cli', 'tauri.js');

function run(label, command, args, cwd) {
  console.log(`\n=== ${label} ===`);
  const result = spawnSync(command, args, { cwd, stdio: 'inherit', env: process.env });
  if (result.error) throw new Error(`${label} could not start: ${result.error.message}`);
  if (result.status !== 0) throw new Error(`${label} failed with exit code ${String(result.status)}`);
}

function runNpm(label, args, cwd) {
  // Node 24 can reject a nested npm.cmd spawn with EINVAL on Windows. Invoke
  // npm's JavaScript entry point through the current Node executable instead.
  if (process.platform === 'win32') {
    run(label, process.execPath, [npmCli, ...args], cwd);
  } else {
    run(label, npm, args, cwd);
  }
}

/** Like `run`, but captures output (echoed after completion) for inspection. */
function runCaptured(label, command, args, cwd) {
  console.log(`\n=== ${label} ===`);
  const result = spawnSync(command, args, {
    cwd,
    encoding: 'utf8',
    env: process.env,
    maxBuffer: 64 * 1024 * 1024,
  });
  if (result.error) throw new Error(`${label} could not start: ${result.error.message}`);
  if (result.stdout) process.stdout.write(result.stdout);
  if (result.stderr) process.stderr.write(result.stderr);
  return result;
}

/**
 * Narrow retry for vitest worker-startup infrastructure failures only.
 * Counted test failures stay red on first failure.
 */
function runUnitTestsStep(label, args, cwd) {
  const command = process.platform === 'win32' ? process.execPath : npm;
  const fullArgs = process.platform === 'win32' ? [npmCli, ...args] : args;
  const first = runCaptured(label, command, fullArgs, cwd);
  if (first.status === 0) return;
  const output = `${first.stdout ?? ''}\n${first.stderr ?? ''}`;
  if (!unitRetryWarrantsRetry(output)) {
    throw new Error(`${label} failed with exit code ${String(first.status)}`);
  }
  console.log(
    `\n=== ${label}: RETRYING ONCE — worker-startup infrastructure failure; no test verdict is being retried ===`
  );
  const second = runCaptured(`${label} (retry after worker-startup failure)`, command, fullArgs, cwd);
  if (second.status !== 0) {
    throw new Error(
      `${label} failed with exit code ${String(second.status)} even after the worker-startup retry`
    );
  }
  console.log(`=== ${label}: recovered on retry — the first run died in worker startup, not in any test ===`);
}

function frontend() {
  run('release version consistency', process.execPath, ['scripts/check-version.mjs'], appRoot);
  run('dead-code check', process.execPath, ['scripts/check-dead-code.mjs'], appRoot);
  runNpm('frontend typecheck', ['run', 'typecheck'], appRoot);
  runNpm('frontend test-source typecheck', ['run', 'typecheck:test'], appRoot);
  runNpm('frontend E2E typecheck', ['run', 'typecheck:e2e'], appRoot);
  runNpm('frontend React-hooks lint', ['run', 'lint'], appRoot);
  runUnitTestsStep('frontend unit tests', ['test', '--', '--run'], appRoot);
  runNpm('frontend build', ['run', 'build'], appRoot);
}

function rust({ skipBuild = false } = {}) {
  if (process.platform !== 'win32') {
    throw new Error('Rust/Tauri verification requires Windows.');
  }
  // `tauri::generate_context!()` validates frontendDist at compile time.
  if (!skipBuild) {
    runNpm('frontend bundle for Rust/Tauri context', ['run', 'build'], appRoot);
  }
  run('Rust format', 'cargo', ['fmt', '--', '--check'], rustRoot);
  run('Rust tests', 'cargo', ['test'], rustRoot);
  run('Rust clippy', 'cargo', ['clippy', '--all-targets', '--all-features', '--', '-D', 'warnings'], rustRoot);
}

function version() {
  run('release version consistency', process.execPath, ['scripts/check-version.mjs'], appRoot);
}

function e2e() {
  runNpm('E2E', ['run', 'e2e'], appRoot);
}

function tauri() {
  if (process.platform !== 'win32') {
    throw new Error('Tauri release verification requires Windows.');
  }
  run('Tauri release executable', process.execPath, [tauriCli, 'build', '--no-bundle'], appRoot);
}

const mode = process.argv[2];
switch (mode) {
  case 'frontend':
    frontend();
    break;
  case 'version':
    version();
    break;
  case 'rust':
    rust();
    break;
  case 'e2e':
    e2e();
    break;
  case 'tauri':
    tauri();
    break;
  case 'fast':
    frontend();
    rust({ skipBuild: true });
    break;
  case 'full':
    frontend();
    rust({ skipBuild: true });
    e2e();
    tauri();
    break;
  default:
    throw new Error('usage: node scripts/verify.mjs <frontend|rust|version|e2e|tauri|fast|full>');
}
