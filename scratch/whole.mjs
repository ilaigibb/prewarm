// Whole Cargo builds of real projects with each compiler of plan.json, in turns.
// plan.json: { rounds, variants: { name: { commit, env?, args? } } }. The workflow has linked the toolchain of each name.
import { spawnSync } from 'node:child_process'
import fs from 'node:fs'
import path from 'node:path'
const here = import.meta.dirname, out = path.join(process.env.RUNNER_TEMP, 'logs'), tool = path.join(process.env.RUNNER_TEMP, 'whole.exe')
const plan = JSON.parse(fs.readFileSync(path.join(here, 'plan.json'), 'utf8')), names = Object.keys(plan.variants)
const projects = {
	ripgrep: { from: ['https://github.com/BurntSushi/ripgrep', '14.1.1'], edit: 'crates/core/main.rs', rounds: 3, release: true },
	'rust-analyzer': { from: ['https://github.com/rust-lang/rust-analyzer', '2026-06-01'], edit: 'crates/hir/src/lib.rs', rounds: 3, pick: ['-p', 'rust-analyzer'] },
	// The workflow has put it in place, with its generated files.
	amberite: { edit: 'packages/engine/src/lib.rs', rounds: 2, pick: ['-p', 'amberite-core'] },
	engine: { rounds: 2, pick: ['-p', 'engine', '--no-default-features', '--lib'] },
}
const project = process.env.EXP_PROJECT, p = projects[project], ours = project === 'amberite' || project === 'engine', dir = `C:/p/${ours ? 'amberite' : project}`
fs.mkdirSync(out, { recursive: true })
const must = (cmd, args, cwd) => { const r = spawnSync(cmd, args, { cwd, encoding: 'utf8', maxBuffer: 1e9 }); if (r.status !== 0) { console.log(cmd, args.join(' '), r.stderr?.slice(-3000)); process.exit(1) } return r.stdout.trim() }
must('rustc', [`+${names[0]}`, '--edition=2024', '-O', path.join(here, 'whole.rs'), '-o', tool])
if (p.from) must('git', ['clone', '-q', '--depth', '1', '--branch', p.from[1], p.from[0], dir])
fs.rmSync(path.join(dir, 'rust-toolchain.toml'), { force: true }); fs.rmSync(path.join(dir, 'rust-toolchain'), { force: true })
must('cargo', [`+${names[0]}`, 'fetch', '--locked'], dir)
const results = [], line = path.join(out, 'line.json')
const run = (name, what, round, args, last = [], keep = false) => {
	const v = plan.variants[name], target = `C:/t/${name.replaceAll(' ', '-')}`
	fs.rmSync(line, { force: true })
	const r = spawnSync(tool, [line, 'cargo', `+${name}`, ...args, '--locked', '--offline', ...(p.pick ?? []), ...last], { cwd: dir, encoding: 'utf8', maxBuffer: 1e9, env: { ...process.env, CARGO_TARGET_DIR: target, ...v.env } })
	const m = JSON.parse(fs.readFileSync(line, 'utf8'))
	if (!m.ok) console.log(r.stderr?.slice(-4000))
	if (keep) fs.writeFileSync(path.join(out, `${what}-${round}-${name}.txt`), r.stdout + r.stderr)
	results.push({ project, name, what, round, ...m })
	console.log(`${what}, round ${round}, ${name}: ${m.total} s, ${m.cpu} s of CPU (${m.kernel} in Windows), ${m.ram} GB of RAM, ${m.commit} GB committed${m.ok ? '' : ' FAILED'}`)
}
// Amberite's first build into an empty target folder only notes what to generate, and fails. Its notes are kept.
const notes = 'C:/rsfx'
const clean = (name) => {
	const target = `C:/t/${name.replaceAll(' ', '-')}`
	fs.rmSync(target, { recursive: true, force: true })
	if (project === 'amberite') fs.cpSync(notes, `${target}/rsfx`, { recursive: true, preserveTimestamps: true })
}
if (project === 'amberite') {
	const prime = () => spawnSync('cargo', [`+${names[0]}`, 'check', '--locked', '--offline', ...p.pick], { cwd: dir, encoding: 'utf8', maxBuffer: 1e9, env: { ...process.env, CARGO_TARGET_DIR: 'C:/t/prime' } })
	let r = prime(); for (let i = 0; i < 3 && r.status !== 0; i++) r = prime()
	if (r.status !== 0) { console.log(r.stderr.slice(-4000)); process.exit(1) }
	fs.cpSync('C:/t/prime/rsfx', notes, { recursive: true, preserveTimestamps: true }); fs.rmSync('C:/t/prime', { recursive: true, force: true })
}
// The dependencies of `engine`, built once with each compiler. The first tries only note what to generate, and fail.
if (project === 'engine') for (const n of names) {
	const env = { ...process.env, CARGO_TARGET_DIR: `C:/t/${n}`, ...plan.variants[n].env }
	let r; for (let i = 0; i < 4 && r?.status !== 0; i++) r = spawnSync('cargo', [`+${n}`, 'test', '--no-run', '--locked', '--offline', ...p.pick], { cwd: dir, encoding: 'utf8', maxBuffer: 1e9, env })
	if (r.status !== 0) { console.log(r.stderr.slice(-4000)); process.exit(1) }
}
const forget = (n) => must('cargo', [`+${n}`, 'clean', '-p', 'engine', '--locked', '--offline', '--target-dir', `C:/t/${n}`], dir)
const want = (w) => process.env.EXP_WHAT.split(',').includes(w)
const inTurns = (n) => names.map((_, i) => names[(i + n) % names.length])
for (let round = 1; round <= (p.rounds ?? plan.rounds); round++) {
	if (want('check')) for (const n of inTurns(round)) { clean(n); run(n, 'check', round, ['check']) }
	if (want('build')) {
		for (const n of inTurns(round + 1)) { clean(n); run(n, 'build', round, ['build']) }
		for (const n of inTurns(round)) run(n, 'nothing changed', round, ['build'])
		for (let k = 0; k < (p.edits ?? 2); k++) {
			fs.appendFileSync(path.join(dir, p.edit), `\n#[allow(dead_code)]\nfn probe_${round}_${k}() -> usize { ${round * 10 + k} }\n`)
			for (const n of inTurns(round + k)) run(n, 'edit', round * 10 + k, ['build'])
		}
	}
	if (want('engine')) {
		const test = ['test', '--no-run'], lib = 'packages/engine/src/lib.rs', worlds = 'packages/engine/src/rpc/worlds.rs'
		const change = (file, what, text) => { fs.appendFileSync(path.join(dir, file), text); for (const n of inTurns(round)) run(n, what, round, test) }
		for (const n of inTurns(round)) {
			forget(n)
			run(n, 'whole crate', round, test)
		}
		for (let k = 0; k < 2; k++) change(worlds, 'new function', `\nfn probe_${round}_${k}() -> usize { ${round * 10 + k} }\n#[test]\nfn probe_test_${round}_${k}() { assert!(probe_${round}_${k}() > 0); }\n`)
		change(worlds, 'new type', `\n#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]\npub struct Probe${round} { pub a: Option<String>, pub b: Vec<u32> }\n`)
		change(lib, 'comment at the end', `\n// ${round}\n`)
	}
	// Every step of the compiler with its seconds and RAM, one file per build.
	if (want('passes')) {
		const worlds = 'packages/engine/src/rpc/worlds.rs'
		const all = (what) => { for (const n of inTurns(round)) run(n, what, round, ['rustc', '--profile', 'test'], ['--', '-Ztime-passes'], true) }
		for (const n of names) forget(n)
		all('whole-crate')
		fs.appendFileSync(path.join(dir, worlds), `\nfn probe_${round}() -> usize { ${round} }\n#[test]\nfn probe_test_${round}() { assert!(probe_${round}() > 0); }\n`); all('new-function')
		fs.appendFileSync(path.join(dir, worlds), `\n#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]\npub struct Probe${round} { pub a: Option<String>, pub b: Vec<u32> }\n`); all('new-type')
	}
	if (p.release && want('release')) for (const n of inTurns(round)) { clean(n); run(n, 'release', round, ['build', '--release']) }
}
const mid = (l) => l.sort((a, b) => a - b)[l.length >> 1]
console.log('\nMedians: seconds | CPU | kernel | RAM GB | commit GB, and against the first')
for (const what of new Set(results.map((r) => r.what))) {
	const of = (n) => { const o = results.filter((r) => r.what === what && r.name === n); return ['total', 'cpu', 'kernel', 'ram', 'commit'].map((k) => mid(o.map((r) => r[k]))) }
	const first = of(names[0])
	for (const n of names) console.log(`${project} ${what}, ${n}: ${of(n).map((v, i) => `${v.toFixed(2)} (${((v / first[i] - 1) * 100).toFixed(1)}%)`).join(' | ')}`)
}
fs.writeFileSync(path.join(out, 'results.json'), JSON.stringify(results))
if (results.some((r) => !r.ok)) process.exit(1)
