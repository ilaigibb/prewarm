// What `batch.mjs compile` compiles the tests with, without the gate and with it in turns: everything of ours, an
// edit in `shared`, and both checkouts at once. Runs in one checkout of Amberite, with a worktree of it beside it.
import { execFileSync, spawn, spawnSync } from 'node:child_process'
import fs from 'node:fs'
import path from 'node:path'

const [prewarm, other] = process.argv.slice(2).map((p) => path.resolve(p)), own = process.cwd(), temp = process.env.RUNNER_TEMP
if (process.argv[2] === 'both') {
	// Inside the meter: the two builds at the same time, as the queue starts them.
	const args = process.argv.slice(5), dirs = process.argv.slice(3, 5)
	const codes = await Promise.all(dirs.map((cwd, i) => new Promise((done) => spawn(args[0], args.slice(1), { cwd, stdio: 'inherit', env: { ...process.env, CARGO_BUILD_JOBS: ['5', '3'][i] } }).on('close', (code) => { console.log(`build ${i + 1} ended after ${performance.now() / 1000 | 0} s`); done(code) }))))
	process.exit(Math.max(...codes))
}
const env = { ...process.env, CARGO_BUILD_JOBS: '5' }
for (const name of ['CI', 'GITHUB_ACTIONS', 'PREWARM_GATE']) delete env[name]
const run = (cmd, args, more = {}) => spawnSync(cmd, args, { encoding: 'utf8', maxBuffer: 1e9, env, ...more })
const must = (r) => { if (r.status !== 0) { console.log(r.stdout?.slice(-3000), r.stderr?.slice(-8000)); process.exit(1) } return r }
const { packages } = JSON.parse(execFileSync('cargo', ['metadata', '--locked', '--format-version', '1'], { encoding: 'utf8', maxBuffer: 1e9 })), ours = packages.filter((p) => p.source === null)
const members = JSON.parse(execFileSync('cargo', ['metadata', '--no-deps', '--locked', '--format-version', '1'], { encoding: 'utf8', maxBuffer: 1e9 })).packages
const programs = ['amberite-app', 'amberite-core'], others = members.filter((k) => !programs.includes(k.name) && k.targets.some((t) => t.test))
const test = ['cargo', 'test', '--locked', '--no-run', ...[...programs, ...others.map((k) => k.name)].flatMap((n) => ['--package', n]), '--no-default-features', ...others.filter((k) => k.features.default).flatMap((k) => ['--features', `${k.name}/default`]), '--lib', '--bins', '--tests']
const meter = path.join(temp, 'meter.exe'), gate = path.join(temp, 'gate'), results = []
must(run('rustc', ['--edition=2024', '-O', path.join(import.meta.dirname, 'meter.rs'), '-o', meter]))
fs.mkdirSync(gate)

const gb = (mb) => (mb / 1024).toFixed(1)
const measure = (what, kind, both) => {
	const out = path.join(temp, `${results.length}.json`)
	const command = both ? [process.execPath, import.meta.filename, 'both', own, other, prewarm, ...test] : [prewarm, ...test]
	const r = must(run(meter, [out, ...command], { env: kind === 'off' ? env : { ...env, PREWARM_GATE: gate } }))
	const m = JSON.parse(fs.readFileSync(out, 'utf8'))
	results.push({ what, kind, ...m })
	console.log(`\n${what}, ${kind}: ${m.s} s, ${m.cpu} s of CPU | peak ${gb(m.commit)} GB commit, ${gb(m.ram)} GB RAM | least free ${gb(m.freeRam)} GB RAM, ${gb(m.freeCommit)} GB commit | ${m.over8} s over 8 GB${both ? ` | ${r.stdout.trim().replaceAll('\n', ', ')}` : ''}`)
	console.log(`  at the peak: ${m.atPeak}\n  ${m.parts.map((p) => `${p.name} ${p.from}-${p.to} s ${gb(p.mb)} GB ${p.cpu} cpu`).join(' | ')}`)
	if (/don't wait/.test(r.stderr)) console.log(r.stderr.split('\n').filter((l) => /don't wait/.test(l)).join('\n'))
	return m
}
const clean = (cwd) => {
	must(run('cargo', ['clean', ...ours.flatMap((p) => ['--package', p.name])], { cwd, env: { ...env, CARGO_TARGET_DIR: 'target/dev' } }))
	fs.rmSync(path.join(cwd, 'target/dev/debug/incremental'), { recursive: true, force: true })
}
/** `one`: only one huge crate at a time. `fit`: also several, when together they need no more than the largest. */
const setGate = (kind) => { if (kind !== 'off') fs.writeFileSync(path.join(gate, 'gate.json'), JSON.stringify({ limit: kind === 'one' ? 1 : Math.max(...Object.values(huge)), crates: huge })) }

// The first build of a fresh checkout only generates the contracts, and fails.
if (run(prewarm, test).status !== 0) must(run(prewarm, test))
console.log(must(run(prewarm, ['seed'], { cwd: other })).stderr)
clean(own)
const first = measure('all of ours', 'off'), huge = {}
for (const p of first.parts) if (p.mb >= 1200 && !/^(cargo|node|java|rust-lld|link)$/.test(p.name)) huge[p.name] = Math.max(huge[p.name] ?? 0, p.mb)
console.log('\nhuge:', JSON.stringify(huge))
let edits = 0
for (const order of [['one', 'fit', 'off'], ['fit', 'off', 'one']]) {
	// Each kind needs an edit of its own, as the one before it compiled this one.
	for (const kind of order) { setGate(kind); fs.appendFileSync('packages/shared/src/lib.rs', `\npub fn gate_${++edits}() -> u32 { ${edits} }\n`); measure('an edit in shared', kind) }
	for (const kind of order) { setGate(kind); clean(own); measure('all of ours', kind) }
}
for (const kind of ['off', 'fit', 'one']) { setGate(kind); clean(own); clean(other); measure('two checkouts at once', kind, true) }
console.log('\nAverages: seconds | CPU | peak commit | peak RAM | least free RAM | least free commit')
const mean = (l) => l.reduce((a, b) => a + b, 0) / l.length
for (const what of new Set(results.map((r) => r.what))) for (const kind of ['off', 'one', 'fit']) { const l = results.filter((r) => r.what === what && r.kind === kind); console.log(`${what}, ${kind} (${l.length}): ${mean(l.map((r) => r.s)).toFixed(0)} | ${mean(l.map((r) => r.cpu)).toFixed(0)} | ${['commit', 'ram', 'freeRam', 'freeCommit'].map((k) => gb(mean(l.map((r) => r[k])))).join(' | ')}`) }
