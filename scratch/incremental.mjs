// After one small edit: which crates compile again, and how much of each rustc does again. "Checked" counts functions
// whose types were checked, "borrows" those borrow checked, "parts" the codegen units that became machine code.
import { spawnSync } from 'node:child_process'
import fs from 'node:fs'
import path from 'node:path'
const temp = process.env.RUNNER_TEMP, wrap = path.join(temp, 'wrap.exe'), prof = path.join(temp, 'prof')
const run = (cmd, args, env = {}) => spawnSync(cmd, args, { encoding: 'utf8', maxBuffer: 1e9, env: { ...process.env, ...env } })
const made = run('rustc', ['--edition=2024', '-O', path.join(import.meta.dirname, 'wrap.rs'), '-o', wrap])
if (made.status !== 0) throw new Error(made.stderr)
fs.mkdirSync('apps/app/dist', { recursive: true })
const env = { CARGO_INCREMENTAL: '1', CARGO_TARGET_DIR: path.resolve('target/walk'), RUSTC_WRAPPER: wrap, PROF: prof, SQLX_OFFLINE: 'true', TAURI_CONFIG: JSON.stringify(JSON.parse(fs.readFileSync('apps/desktop/tauri-local.conf.json', 'utf8'))) }
const cargo = () => run('cargo', ['test', '--locked', '--package', 'amberite-app', '--package', 'amberite-core', '--package', 'engine', '--no-default-features', '--lib', '--no-run'], env)
const wanted = { checked: 'typeck_root', borrows: 'mir_borrowck', parts: 'codegen_module' }
const count = (crate) => {
	const dir = path.join(prof, crate), file = fs.readdirSync(dir).find((f) => f.endsWith('.mm_profdata'))
	const said = run('summarize', ['summarize', path.join(dir, file.replace('.mm_profdata', ''))]).stdout.split('\n').map((l) => l.split('|').map((c) => c.trim()))
	const head = said.find((l) => l.includes('Item count')), at = head?.indexOf('Item count')
	const of = (name) => Number(said.find((l) => l[1] === name || l[1] === name.replace('_root', ''))?.[at] ?? 0)
	return Object.fromEntries(Object.entries(wanted).map(([k, name]) => [k, of(name)]))
}
const all = {}, rows = []
const build = (what, keep) => {
	fs.rmSync(prof, { recursive: true, force: true }); fs.mkdirSync(prof)
	const start = performance.now(), r = cargo(), s = (performance.now() - start) / 1000
	if (r.status !== 0) { console.log(r.stdout.slice(-2000), r.stderr.slice(-6000)); process.exit(1) }
	const log = fs.existsSync(path.join(prof, 'log')) ? fs.readFileSync(path.join(prof, 'log'), 'utf8').trim().split('\n').map((l) => l.split(' ')) : []
	const crates = log.map(([crate, took]) => ({ crate, took: Number(took), ...count(crate) }))
	if (keep) for (const c of crates) all[c.crate] = c
	console.log(`\n${what}: ${s.toFixed(1)} s, ${crates.length} crates`)
	for (const c of crates) console.log(`  ${c.crate} ${c.took} s: ${Object.keys(wanted).map((k) => `${k} ${c[k]} of ${all[c.crate]?.[k]}`).join(', ')}`)
	const sum = (k) => `${crates.reduce((a, c) => a + c[k], 0)} of ${Object.values(all).reduce((a, c) => a + c[k], 0)}`
	rows.push(`${what}: ${s.toFixed(1)} s | ${crates.length} of ${Object.keys(all).length} crates | ${Object.keys(wanted).map((k) => `${k} ${sum(k)}`).join(' | ')}`)
}
const engine = 'packages/engine/src/rpc/worlds.rs', shared = 'packages/shared/src/lib.rs', contract = 'packages/contracts/src/engine/worlds.ts'
const change = (file, f) => { const s = fs.readFileSync(file, 'utf8'), next = f(s); if (next === s) throw new Error(`nothing changed in ${file}`); fs.writeFileSync(file, next) }
const append = (file, text) => change(file, (s) => `${s}\n${text}\n`)
// The first build of a fresh checkout only generates the contracts, and fails.
cargo()
fs.rmSync(path.resolve('target/walk/debug/incremental'), { recursive: true, force: true })
append(shared, 'pub fn probe() -> u32 { 1000 }')
for (const p of ['engine', 'shared', 'sharing', 'sharing-storage', 'sync', 'amberite-app', 'amberite-core', 'connect', 'copal-run', 'copal-files', 'copal-install', 'copal-library', 'copal-sandbox', 'rsfx', 'rsfx-core']) run('cargo', ['clean', '--package', p], env)
build('everything of ours', true)
build('no edit')
const edits = {
	'engine: a number in one function': (n) => change(engine, (s) => s.replace(/-> ServerStatus \{\n(    std::hint::black_box\(\d+u8\);\n)?/, `-> ServerStatus {\n    std::hint::black_box(${n}u8);\n`)),
	'engine: a comment at the end of a file': (n) => append(engine, `// ${n}`),
	'engine: a comment at the top of a file': (n) => change(engine, (s) => `// ${n}\n${s}`),
	'engine: a type with Clone': (n) => append(engine, `#[derive(Clone)]\npub struct Probe${n} { pub first: String }`),
	'shared: a number in one function': (n) => change(shared, (s) => s.replace(/fn probe\(\) -> u32 \{ \d+ \}/, `fn probe() -> u32 { ${1000 + n} }`)),
	'shared: a comment at the end of a file': (n) => append(shared, `// ${n}`),
	'shared: a comment at the top of a file': (n) => change('packages/shared/src/hash.rs', (s) => s.startsWith('//!') ? s.replace('\n', `\n//! ${n}\n`) : `// ${n}\n${s}`),
	'shared: a new function': (n) => append(shared, `pub fn probe_${n}() -> u32 { ${n} }`),
	'contracts: a new type': (n) => { change(contract, (s) => s.replace('export const WorldType =', `export const Aaa${n} = Schema.Struct({ first: Schema.String })\nexport const WorldType =`)); change(engine, (s) => s.replace('fn server_status(', `rsfx::import!({ Aaa${n} } from "@amberite/contracts/engine");\nconst _: usize = std::mem::size_of::<Aaa${n}>();\n\nfn server_status(`)) },
}
// The first of each kind is dropped: some leave more behind for the next.
for (let n = 1; n <= 2; n++) for (const [what, edit] of Object.entries(edits)) { edit(n); build(`${what}, ${n}`) }
console.log('\nSummary'); for (const r of rows) console.log(r)
