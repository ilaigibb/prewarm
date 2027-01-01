// Compiles what `test engine` compiles and logs its memory: all our crates from nothing, and after a one-line edit.
import { spawnSync } from 'node:child_process'
import fs from 'node:fs'
import path from 'node:path'
import { describe } from './read.mjs'

const logs = path.join(process.env.RUNNER_TEMP, 'logs'), mem = path.join(process.env.RUNNER_TEMP, 'mem.exe'), rust = 'packages/engine/src/rpc/worlds.rs'
fs.mkdirSync(logs, { recursive: true })
const run = (cmd, args, env = {}) => spawnSync(cmd, args, { encoding: 'utf8', maxBuffer: 1e9, env: { ...process.env, ...env } })
const made = run('rustc', ['--edition=2024', '-O', path.join(import.meta.dirname, 'mem.rs'), '-o', mem])
if (made.status !== 0) throw new Error(made.stderr)
fs.mkdirSync('apps/app/dist', { recursive: true })
const base = { CARGO_INCREMENTAL: '1', CARGO_TARGET_DIR: 'C:/t', RUSTC_WRAPPER: mem, SQLX_OFFLINE: 'true', TAURI_CONFIG: JSON.stringify(JSON.parse(fs.readFileSync('apps/desktop/tauri-local.conf.json', 'utf8'))) }
const packages = ['--locked', '--package', 'amberite-app', '--package', 'amberite-core', '--package', 'engine', '--no-default-features', '--lib']
const ours = JSON.parse(run('cargo', ['metadata', '--locked', '--format-version', '1']).stdout).packages.filter((p) => p.source === null).map((p) => p.name)
const build = (label, env = {}) => {
	const log = path.join(logs, `${label.replaceAll(' ', '-')}.txt`)
	const r = run(mem, ['run', log, 'cargo', 'test', ...packages, '--no-run'], { ...base, ...env })
	if (r.status !== 0) { console.log(r.stdout.slice(-3000), r.stderr.slice(-8000)); process.exit(1) }
	console.log(`\n${label}: ${describe(log)}`)
}
const clean = () => {
	const r = run('cargo', ['clean', ...ours.flatMap((name) => ['--package', name])], base)
	if (r.status !== 0) throw new Error(r.stderr)
	fs.rmSync('C:/t/debug/incremental', { recursive: true, force: true })
}
let edits = 0
const edit = () => fs.writeFileSync(rust, fs.readFileSync(rust, 'utf8').replace('-> ServerStatus {\n', `-> ServerStatus {\n    std::hint::black_box(${++edits}u32);\n`))

// The first build of a fresh checkout only generates the contracts, and fails.
run('cargo', ['build', '--locked', '--package', 'shared'], base)
build('everything, with other crates')
for (const [round, jobs] of [[1, 4], [2, 4], [3, 3], [4, 5]]) {
	clean()
	build(`full ${round}, ${jobs} jobs`, { CARGO_BUILD_JOBS: String(jobs) })
	edit()
	build(`line ${round}, ${jobs} jobs`, { CARGO_BUILD_JOBS: String(jobs) })
}
