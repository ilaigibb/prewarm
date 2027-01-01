// Real changes from real branches: what each one makes the compiler do again. Each starts from a finished build of the code before it.
import { spawnSync } from 'node:child_process'
import fs from 'node:fs'
import path from 'node:path'
const temp = process.env.RUNNER_TEMP, wrap = path.join(temp, 'wrap.exe'), prof = path.join(temp, 'prof')
const run = (cmd, args, env = {}) => spawnSync(cmd, args, { encoding: 'utf8', maxBuffer: 1e9, env: { ...process.env, ...env } })
const made = run('rustc', ['--edition=2024', '-O', path.join(import.meta.dirname, 'wrap.rs'), '-o', wrap])
if (made.status !== 0) throw new Error(made.stderr)
const env = { CARGO_INCREMENTAL: '1', CARGO_TARGET_DIR: path.resolve('target/walk'), RUSTC_WRAPPER: wrap, PROF: prof, SQLX_OFFLINE: 'true',  }
const cargo = () => run('cargo', ['test', '--locked', '--package', 'engine', '--no-default-features', '--lib', '--no-run'], env)
const wanted = { checked: 'typeck_root', borrows: 'mir_borrowck', parts: 'codegen_module' }
const count = (crate) => {
	const dir = path.join(prof, crate), file = fs.readdirSync(dir).filter((f) => f.endsWith('.mm_profdata')).sort((a, b) => fs.statSync(path.join(dir, b)).mtimeMs - fs.statSync(path.join(dir, a)).mtimeMs)[0]
	const base = path.join(dir, file.replace('.mm_profdata', '')), did = run('summarize', ['summarize', '--json', base])
	const json = fs.readdirSync(dir).find((f) => f.endsWith('.json'))
	if (!json) throw new Error(`summarize, ${did.status}: ${did.stdout} ${did.stderr} ${did.error} ${fs.readdirSync(dir)}`)
	const events = JSON.parse(fs.readFileSync(path.join(dir, json), 'utf8')).query_data
	const ms = (d) => (d?.secs ?? 0) * 1000 + (d?.nanos ?? 0) / 1e6
	const passes = fs.readFileSync(path.join(dir, 'passes'), 'utf8').split('\n').flatMap((l) => { const m = /^time:\s+([\d.]+);.*?\s(\S+)$/.exec(l.trim()); return m && m[1] > 0.3 ? [`${m[2]} ${m[1]}`] : [] })
	const top = events.map((e) => [e.label, ms(e.self_time), e.invocation_count, ms(e.incremental_load_time)]).sort((a, b) => b[1] - a[1]).slice(0, 14).map(([l, t, n]) => `${l} ${(t / 1000).toFixed(2)} s, ${n} times`)
	const of = (name) => events.find((e) => e.label === name)?.invocation_count ?? 0
	return { ...Object.fromEntries(Object.entries(wanted).map(([k, name]) => [k, of(name) || of(name.replace('_root', ''))])), top, passes }
}
const group = JSON.parse(fs.readFileSync(path.join(import.meta.dirname, 'replay.json'), 'utf8'))[Number(process.argv[2])]
const must = (cmd, args) => { const r = run(cmd, args, { MSYS_NO_PATHCONV: '1' }); if (r.status !== 0) throw new Error(`${cmd} ${args}: ${r.stdout} ${r.stderr} ${r.error}`) ; return r.stdout }
let lock
const go = (sha) => {
	must('git', ['fetch', '--quiet', '--depth=1', 'origin', sha]); must('git', ['checkout', '--quiet', '--force', sha]); must('git', ['submodule', 'update', '--quiet', '--init', '--depth=1', 'packages/effect-rs'])
	fs.mkdirSync('apps/app/dist', { recursive: true })
	env.TAURI_CONFIG = JSON.stringify(JSON.parse(fs.readFileSync('apps/desktop/tauri-local.conf.json', 'utf8')))
	const now = fs.readFileSync('pnpm-lock.yaml', 'utf8')
	if (now !== lock) must('cmd', ['/c', 'pnpm install --frozen-lockfile --filter . --filter @amberite/contracts... --filter @rsfx/codegen...']); lock = now
}
const build = () => {
	fs.rmSync(prof, { recursive: true, force: true }); fs.mkdirSync(prof)
	const start = performance.now(); let r, tries = 0
	// The first build after new contracts only generates them, and fails.
	do { r = cargo(); tries++ } while (r.status !== 0 && tries < 3)
	const s = (performance.now() - start) / 1000
	const log = fs.existsSync(path.join(prof, 'log')) ? [...new Map(fs.readFileSync(path.join(prof, 'log'), 'utf8').trim().split('\n').map((l) => [l.split(' ')[0], l.split(' ').slice(1)]))] : []
	return { s, tries, ok: r.status === 0, said: r.stderr.slice(-1500), crates: r.status === 0 ? log.map(([crate, [took, ram, commit]]) => ({ crate, took: Number(took), ram, commit, ...count(crate) })) : [] }
}
const all = {}, rows = []
for (const { from, to, kind, what, lines } of group) {
	try {
		go(from); const before = build(); if (!before.ok) { console.log('does not compile before:', what, before.said); continue }
		if (rows.length === 0 && !all.first) { const e = before.crates.find((c) => c.crate === 'engine-test'); all.first = e; console.log(`FULL: ${before.s.toFixed(1)} s, engine ${e.took} s, ${e.parts} parts, ${e.ram} MB RAM, ${e.commit} MB reserved | ${before.crates.map((c) => `${c.crate} ${c.took} s ${c.parts}`).join(', ')}\n  steps: ${e.passes.join(', ')}`) }
		for (const c of before.crates) if (!all[c.crate] || c.checked > all[c.crate].checked) all[c.crate] = c
		go(to); const b = build(); if (!b.ok) { console.log('does not compile:', what, b.said); continue }
		const engine = b.crates.find((c) => c.crate === 'engine-test'), full = all['engine-test']
		console.log(`\n${kind}: ${what} (${lines} lines): ${b.s.toFixed(1)} s, ${b.tries} tries`)
		for (const c of b.crates) console.log(`  ${c.crate} ${c.took} s: checked ${c.checked}, borrows ${c.borrows}, parts ${c.parts}`)
		if (engine) console.log(`  steps: ${engine.passes.join(', ')}\n  most time: ${engine.top.join(' | ')}`)
		rows.push([kind, lines, b.s.toFixed(1) + ' s', b.crates.length + ' crates', engine ? `engine ${engine.took} s, checked ${engine.checked} of ${full.checked}, parts ${engine.parts} of ${full.parts}, ${engine.ram} MB RAM, ${engine.commit} MB reserved` : 'engine not compiled', what].join(' | '))
	} catch (error) { console.log('failed:', what, String(error).slice(0, 1500)) }
}
console.log('\nSummary'); for (const r of rows) console.log(r)
