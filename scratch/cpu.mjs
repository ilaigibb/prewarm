// Where the processor time of our own build goes, function by function: a full library, a line edit and a new type.
import { spawnSync } from 'node:child_process'
import fs from 'node:fs'
import path from 'node:path'
import zlib from 'node:zlib'
const dir = process.env.RUNNER_TEMP, tool = path.join(dir, 'replay.exe'), rust = 'packages/engine/src/rpc/worlds.rs', out = path.join(dir, 'logs')
const rustc = 'C:/c/' + process.env.EXP_BUILD + '/bin/rustc.exe', front = process.env.EXP_FRONT ?? '4'
fs.mkdirSync(out, { recursive: true }); fs.mkdirSync('C:/o', { recursive: true })
const args = (unit) => ['replay', path.join(dir, `${unit}.txt`), '-Zunstable-options', `--jobs-frontend=${front}`]
const env = (unit) => ({ ...process.env, EXP_INC: `C:/i/${unit}`, EXP_OUT: 'C:/o', EXP_JOBS: '4', EXP_RUSTC: rustc })
const plain = (unit) => { fs.mkdirSync(`C:/i/${unit}`, { recursive: true }); const r = spawnSync(tool, args(unit), { encoding: 'utf8', env: env(unit) }); console.log(unit, r.stdout.trim(), r.stderr.slice(0, 2000)) }
const record = (unit, name) => {
	fs.mkdirSync(`C:/i/${unit}`, { recursive: true })
	const file = path.join(out, `${name}.json.gz`)
	const r = spawnSync('C:/samply/samply.exe', ['record', '--save-only', '--unstable-presymbolicate', '--symbol-dir', path.dirname(rustc), '-o', file, '--', tool, ...args(unit)], { encoding: 'utf8', env: env(unit), maxBuffer: 1e9 })
	console.log(name, r.status, r.stdout?.slice(-600), r.stderr?.slice(-1500))
	try { report(file, name) } catch (e) { console.log(e.stack) }
}
function report(file, name) {
	const p = JSON.parse(zlib.gunzipSync(fs.readFileSync(file)))
	const side = file.replace(/\.json\.gz$/, '.syms.json'), syms = fs.existsSync(side) ? JSON.parse(fs.readFileSync(side, 'utf8')) : undefined
	const find = new Map(syms?.data.map((d) => [d.debug_name, d.symbol_table]))
	const look = (lib, at) => { const t = find.get(lib); if (!t) return; let lo = 0, hi = t.length - 1; while (lo < hi) { const m = (lo + hi + 1) >> 1; if (t[m].rva <= at) lo = m; else hi = m - 1 } return t[lo] && at < t[lo].rva + (t[lo].size ?? 1e9) ? syms.string_table[t[lo].symbol] : undefined }
	const self = new Map(), all = new Map(), libs = new Map(), threads = new Map(); let total = 0
	const add = (m, k, v) => m.set(k, (m.get(k) ?? 0) + v)
	for (const t of p.threads.filter((t) => /rustc|lld/.test(t.processName ?? ''))) {
		const st = t.stackTable, ft = t.frameTable, fn = t.funcTable, names = new Map(), strs = t.stringArray ?? p.shared?.stringArray
		const nameOf = (f) => { if (!names.has(f)) { const func = ft.func[f], r = fn.resource[func], lib = r >= 0 ? p.libs[t.resourceTable.lib[r]]?.debugName : undefined; names.set(f, [lib ?? '?', (lib && look(lib, ft.address[f])) ?? strs[fn.name[func]]]) } return names.get(f) }
		const s = t.samples, cpu = s.threadCPUDelta
		for (let i = 0; i < s.length; i++) {
			const w = (cpu?.[i] ?? 1000) / 1000; if (!w || s.stack[i] == null) continue
			total += w; add(threads, t.name, w)
			const seen = new Set(); let first = true
			for (let k = s.stack[i]; k != null; k = st.prefix[k]) { const [lib, n] = nameOf(st.frame[k]), key = `${lib} ${n}`; if (first) { add(self, key, w); add(libs, lib, w); first = false } if (!seen.has(key)) { seen.add(key); add(all, key, w) } }
		}
	}
	const top = (m, n) => [...m].sort((a, b) => b[1] - a[1]).slice(0, n).map(([k, v]) => `${(v / total * 100).toFixed(1).padStart(5)}% ${(v / 1000).toFixed(2).padStart(7)} s  ${k.slice(0, 230)}`).join('\n')
	const text = `${name}: ${(total / 1000).toFixed(1)} s of processor time\n\nBY FILE\n${top(libs, 12)}\n\nBY THREAD\n${top(threads, 20)}\n\nSELF\n${top(self, 120)}\n\nWITH WHAT THEY CALL\n${top(all, 400)}\n`
	fs.writeFileSync(path.join(out, `${name}.txt`), text); console.log(text.split('WITH WHAT')[0].split('\n').slice(0, 110).join('\n'))
}
const what = process.env.EXP_WHAT
if (what === 'lib' || what === 'test') record(what, what)
else {
	plain('test')
	const line = (n) => { const s = fs.readFileSync(rust, 'utf8'); fs.writeFileSync(rust, s.replace('-> ServerStatus {\n', `-> ServerStatus {\n    std::hint::black_box(${n}u32);\n`)) }
	line(1); plain('test')
	if (what === 'line') { line(2); record('test', 'line') }
	else { fs.appendFileSync(rust, `\n#[derive(Clone, Debug, PartialEq)]\npub struct Derived1 { pub first: String }\n`); record('test', 'type') }
}
