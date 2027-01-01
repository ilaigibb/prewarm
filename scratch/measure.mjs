// Compiles `engine` alone with each compiler of plan.json, in turns: in full, after a one-line edit, after a new type
// with derives. plan.json: { rounds, variants: { name: { rustc?, env?, flags? } } }.
import { spawnSync } from 'node:child_process'
import fs from 'node:fs'
import path from 'node:path'
const here = import.meta.dirname, dir = process.env.RUNNER_TEMP, tool = path.join(dir, 'replay.exe'), rust = 'packages/engine/src/rpc/worlds.rs'
const plan = JSON.parse(fs.readFileSync(path.join(here, process.env.EXP_PLAN ?? 'plan.json'), 'utf8')), names = Object.keys(plan.variants), logs = path.join(dir, 'logs')
fs.mkdirSync(logs, { recursive: true })
const run = (cmd, args, env = {}) => spawnSync(cmd, args, { encoding: 'utf8', maxBuffer: 1e9, env: { ...process.env, ...env } })
const must = (cmd, args, env) => { const r = run(cmd, args, env); if (r.status !== 0) { console.log(cmd, args.join(' '), r.error ?? '', r.stdout?.slice(-3000), r.stderr?.slice(-6000)); process.exit(1) } return r.stdout }
if (process.argv[2] === 'base') {
	must('rustc', ['--edition=2024', '-O', path.join(here, 'replay.rs'), '-o', tool])
	const env = { CARGO_INCREMENTAL: '1', CARGO_TARGET_DIR: 'C:/t', RUSTC_WRAPPER: tool, EXP_DIR: dir, SQLX_OFFLINE: 'true' }, which = ['--locked', '--package', 'engine', '--no-default-features', '--lib']
	const t = performance.now()
	// The first build of a fresh checkout only generates the contracts, and fails.
	run('cargo', ['build', ...which], env)
	must('cargo', ['test', ...which, '--no-run'], env); must('cargo', ['build', ...which], env)
	console.log(`everything once: ${((performance.now() - t) / 1000).toFixed(0)} s`)
	process.exit()
}
const results = [], fresh = (d) => { fs.rmSync(d, { recursive: true, force: true }); fs.mkdirSync(d, { recursive: true }) }
const compile = (name, unit, what, round, clean) => {
	const v = plan.variants[name], inc = `C:/i/${name}/${unit}`, out = `C:/o/${name}`
	if (clean) fresh(inc)
	fs.mkdirSync(out, { recursive: true })
	const said = path.join(logs, `${what.replaceAll(' ', '-')}-${round}-${name}.txt`)
	const started = performance.now(), r_ms = () => performance.now() - started + 500
	const r = run(tool, ['replay', path.join(dir, `${unit}.txt`), '-Zunstable-options', `--jobs-frontend=${v.front ?? 4}`, ...(v.flags ?? [])], { EXP_INC: inc, EXP_OUT: out, EXP_JOBS: '4', EXP_SAID: said, ...(name === 'names' ? { EXP_STDOUT: said.replace('.txt', '.stdout.txt') } : {}), ...(v.rustc ? { EXP_RUSTC: v.rustc } : {}), ...v.env })
	if (name === 'names') {
		const into = path.join(inc, fs.readdirSync(inc)[0]), now = path.join(into, fs.readdirSync(into).filter((f) => !f.endsWith('.lock')).sort().at(-1))
		fs.writeFileSync(said.replace('.txt', '.files.txt'), fs.readdirSync(now).map((f) => { const s = fs.statSync(path.join(now, f)); return `${Date.now() - s.mtimeMs < r_ms() ? 'new' : 'old'} ${s.size} ${f}` }).join('\n'))
	}
	const m = JSON.parse(r.stdout.trim().split('\n').at(-1))
	if (!m.ok) console.log(r.stderr)
	results.push({ name, what, round, ...m })
	console.log(`${what}, round ${round}, ${name}: ${m.total} s (front ${m.front}), ${m.cpu} s of CPU (${m.kernel} in Windows), ${m.ram} GB of RAM, ${m.commit} GB committed${m.ok ? '' : ' FAILED'}`)
}
const inTurns = (n) => names.map((_, i) => names[(i + n) % names.length]), want = (w) => process.env.EXP_WHAT.split(',').includes(w)
const line = (n) => { const s = fs.readFileSync(rust, 'utf8'); fs.writeFileSync(rust, s.replace('-> ServerStatus {\n', `-> ServerStatus {\n    std::hint::black_box(${n}u32);\n`)) }
const type = (n) => fs.appendFileSync(rust, `\n#[derive(Clone, Debug, PartialEq)]\npub struct Derived${n} { pub first: String }\n`)
compile(names[0], 'lib', 'warm up', 0, true)
for (let round = 1; round <= plan.rounds; round++) {
	if (want('lib')) for (const n of inTurns(round)) compile(n, 'lib', 'full lib', round, true)
	if (want('test') || (round === 1 && (want('line') || want('type')))) for (const n of inTurns(round + 1)) compile(n, 'test', 'full test', round, true)
	if (want('line')) { line(round); for (const n of inTurns(round)) compile(n, 'test', 'line', round, false) }
	if (want('type')) { type(round); for (const n of inTurns(round + 1)) compile(n, 'test', 'type', round, false) }
}
const mid = (l) => l.sort((a, b) => a - b)[l.length >> 1]
console.log('\nMedians: seconds | front | CPU | kernel | RAM GB | commit GB, and against the first')
for (const what of new Set(results.map((r) => r.what))) {
	const of = (n) => { const o = results.filter((r) => r.what === what && r.name === n); return ['total', 'front', 'cpu', 'kernel', 'ram', 'commit'].map((k) => mid(o.map((r) => r[k]))) }
	if (what === 'warm up') continue
	const first = of(names[0])
	for (const n of names) console.log(`${what}, ${n}: ${of(n).map((v, i) => `${v.toFixed(2)} (${((v / first[i] - 1) * 100).toFixed(1)}%)`).join(' | ')}`)
}
console.log('\nFastest of each: seconds')
for (const what of new Set(results.map((r) => r.what))) { const best = (n) => Math.min(...results.filter((r) => r.what === what && r.name === n).map((r) => r.total)); if (what !== 'warm up') console.log(`best ${what}: ${names.map((n) => `${n} ${best(n).toFixed(1)} (${((best(n) / best(names[0]) - 1) * 100).toFixed(1)}%)`).join(' | ')}`) }
fs.writeFileSync(path.join(logs, 'results.json'), JSON.stringify(results))
if (results.some((r) => !r.ok)) process.exit(1)
