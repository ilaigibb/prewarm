// What makes each crate's functions red after a real or made-up change. Every change starts from the same finished build:
// the checkout is an overlay, and a change only writes into its own layer.
import { spawnSync } from 'node:child_process'
import fs from 'node:fs'
import path from 'node:path'
const root = '/mnt/work', at = `${root}/at`, causes = `${root}/causes`, here = import.meta.dirname
const sh = (cmd, { cwd = at, env = {}, may } = {}) => { const r = spawnSync('bash', ['-ec', cmd], { cwd, encoding: 'utf8', maxBuffer: 1e9, env: { ...process.env, ...env } }); if (r.status !== 0 && !may) throw new Error(`${cmd}: ${r.stdout.slice(-2000)} ${r.stderr.slice(-4000)}`); return r }
const layer = (lower, upper) => {
	sh(`mountpoint -q ${at} && sudo umount ${at} || true; sudo rm -rf ${root}/w; mkdir -p ${at} ${lower} ${upper} ${root}/w; sudo mount -t overlay overlay -o lowerdir=${lower},upperdir=${upper},workdir=${root}/w ${at}`, { cwd: '/' })
}
const env = { CARGO_INCREMENTAL: '1', RUSTC_WRAPPER: path.join(here, 'wrap.sh'), CAUSES: causes, SQLX_OFFLINE: 'true', ...(process.env.MODE === 'causes' ? { RUSTUP_TOOLCHAIN: 'causes' } : {}) }
const build = () => {
	fs.rmSync(causes, { recursive: true, force: true }); fs.mkdirSync(causes)
	const start = performance.now(); let r, tries = 0
	// The first build after new contracts only generates them, and fails.
	do { r = sh('cargo test --package engine --no-default-features --lib --no-run', { env, may: true }); tries++ } while (r.status !== 0 && tries < 2)
	return { s: (performance.now() - start) / 1000, tries, ok: r.status === 0, said: r.stderr }
}
const install = "pnpm install --frozen-lockfile --filter . --filter '@amberite/contracts...' --filter '@rsfx/codegen...'"
const modules = () => sh('git submodule update --quiet --init --depth=1 packages/effect-rs')
const kinds = ['typeck_root', 'mir_borrowck', 'optimized_mir', 'compile_codegen_unit', 'effective_visibilities', 'coherent_trait']
const count = (list) => [...list.reduce((m, x) => m.set(x, (m.get(x) ?? 0) + 1), new Map())].sort((a, b) => b[1] - a[1])
const made = () => Object.fromEntries(fs.readFileSync(`${causes}/log`, 'utf8').trim().split('\n').map((l) => l.split(' ')).map(([c, s, id]) => [c, { s: Number(s), id }]))
const ran = (crate) => {
	const dir = `${causes}/${crate}.prof`, file = fs.readdirSync(dir).filter((f) => f.endsWith('.mm_profdata')).map((f) => [fs.statSync(path.join(dir, f)).mtimeMs, f]).sort((a, b) => b[0] - a[0])[0]?.[1]
	if (!file) return 'no profile'
	sh(`summarize summarize --json ${path.join(dir, file.replace('.mm_profdata', ''))}`, { cwd: dir, may: true })
	const json = fs.readdirSync(dir).find((f) => f.endsWith('.json')); if (!json) return 'no summary'
	const q = JSON.parse(fs.readFileSync(path.join(dir, json), 'utf8')).query_data, of = (n) => q.find((e) => e.label === n)?.invocation_count ?? 0
	return `ran typeck ${of('typeck_root') || of('typeck')}, mir_borrowck ${of('mir_borrowck')}, optimized_mir ${of('optimized_mir')}, codegen units ${of('codegen_module')}`
}
const report = (crate) => {
	if (process.env.MODE !== 'causes') return
	const cause = new Map()
	for (const line of fs.readFileSync(`${causes}/${crate}.red`, 'utf8').split('\n')) { const m = /^RED-CAUSE (.*) <- (.*)$/.exec(line); if (m && !cause.has(m[1])) cause.set(m[1], m[2]) }
	const kind = (n) => n.split('(')[0]
	const chain = (n) => { const all = []; while (cause.has(n) && all.length < 9) { n = cause.get(n); all.push(n) } return all }
	const nodes = [...cause.keys()]
	console.log(`  ${crate}: ${kinds.map((k) => `${k} ${nodes.filter((n) => kind(n) === k).length}`).join(', ')}`)
	for (const k of crate.startsWith('engine') ? kinds : ['typeck_root']) {
		const of = nodes.filter((n) => kind(n) === k); if (!of.length) continue
		console.log(`    ${k} is red because of: ${count(of.map((n) => cause.get(n))).slice(0, 9).map(([n, c]) => `${c}x ${n.slice(0, 150)}`).join(' | ')}`)
		console.log(`      and that because of: ${count(of.map((n) => { const c = chain(n); return `${c.slice(0, -1).map(kind).join(' < ')} < ${c.at(-1).slice(0, 150)}` })).slice(0, 7).map(([n, c]) => `${c}x ${n}`).join(' | ')}`)
	}
}
const { base, changes } = JSON.parse(fs.readFileSync(path.join(here, 'changes.json'), 'utf8'))[process.argv[2]]
sh(`sudo mkdir -p ${root} && sudo chown $USER ${root}`, { cwd: '/' })
layer(`${root}/empty`, `${root}/base`)
sh(`git init -q . && git remote add origin https://github.com/amberitedev/code && git fetch -q --depth=1 origin ${base} && git checkout -q ${base}`); modules(); sh(install)
const first = build(); if (!first.ok) { console.log(first.said.slice(-6000)); process.exit(1) }
const before = made(); console.log(`everything: ${first.s.toFixed(0)} s, ${first.tries} tries`); for (const c of Object.keys(before)) console.log(`  ${c} ${before[c].s.toFixed(1)} s, ${ran(c)}`)
for (const { what, run } of changes) {
	layer(`${root}/base`, `${root}/layer`)
	try {
		sh(run); modules()
		if (sh('git diff --name-only HEAD -- pnpm-lock.yaml packages/effect-rs').stdout) sh(install)
		const b = build()
		console.log(`\n### ${what}: ${b.s.toFixed(1)} s, ${b.tries} tries${b.ok ? '' : ', DOES NOT COMPILE: ' + b.said.split('\n').filter((l) => /^error/.test(l)).slice(0, 4).join(' / ')}`)
		const now = made(); for (const c of Object.keys(now)) { console.log(`  ${c} ${now[c].s.toFixed(1)} s, ${ran(c)}, Cargo's metadata ${now[c].id === before[c]?.id ? 'the same' : `${before[c]?.id} -> ${now[c].id}`}`); report(c) }
		console.log(`  incremental folders of engine: ${fs.readdirSync(`${at}/target/debug/incremental`).filter((d) => d.startsWith('engine-')).join(' ')}`)
	} catch (error) { console.log(`\n### ${what} failed: ${String(error).slice(0, 3000)}`) }
	sh(`sudo umount ${at}; sudo rm -rf ${root}/layer`, { cwd: '/' })
}
