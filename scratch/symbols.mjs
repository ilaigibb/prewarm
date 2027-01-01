// symbols.mjs <dir>: names every address in the .heap files of a folder, into names.json next to them.
import { execFileSync } from 'node:child_process'
import fs from 'node:fs'
import path from 'node:path'
const dir = process.argv[2], heaps = fs.readdirSync(dir).filter((f) => f.endsWith('.heap')).sort()
const text = heaps.map((f) => fs.readFileSync(path.join(dir, f), 'utf8'))
const addresses = new Set(text.flatMap((t) => t.split('\n').filter((l) => l.startsWith('@')).flatMap((l) => l.slice(2).trim().split(' '))))
const sh = (cmd, ...args) => execFileSync(cmd, args, { encoding: 'utf8', maxBuffer: 4e9 })
const maps = text.at(-1).split('MAPPED_LIBRARIES:')[1].split('\n').map((l) => l.match(/^(\w+)-(\w+) (\S+) (\w+) \S+ \d+\s+(\/.*)$/)).filter((m) => m?.[3].includes('x')).map((m) => ({ from: parseInt(m[1], 16), to: parseInt(m[2], 16), offset: parseInt(m[4], 16), file: m[5] }))
const libs = new Map()
const lib = (file) => {
	if (!libs.has(file)) {
		const load = sh('readelf', '-lW', file).split('\n').map((l) => l.match(/^\s+LOAD\s+0x(\w+) 0x(\w+) 0x\w+ 0x(\w+)/)).filter(Boolean).map((m) => ({ offset: parseInt(m[1], 16), at: parseInt(m[2], 16), size: parseInt(m[3], 16) }))
		let out = sh('nm', '-nC', '--defined-only', file)
		if (out.length < 1000) out = sh('nm', '-nCD', '--defined-only', file)
		const syms = out.split('\n').map((l) => l.match(/^(\w+) [tTwWvViu] (.*)$/)).filter(Boolean)
		console.log(path.basename(file), syms.length, 'symbols')
		libs.set(file, { load, at: Float64Array.from(syms, (m) => parseInt(m[1], 16)), name: syms.map((m) => m[2]) })
	}
	return libs.get(file)
}
const names = {}
for (const a of addresses) {
	const n = parseInt(a, 16) - 1, m = maps.find((x) => x.from <= n && n < x.to)
	if (!m) continue
	const l = lib(m.file), off = n - m.from + m.offset, seg = l.load.find((s) => s.offset <= off && off < s.offset + s.size)
	if (!seg) continue
	const v = off - seg.offset + seg.at
	let lo = 0, hi = l.at.length - 1
	while (lo < hi) { const mid = (lo + hi + 1) >> 1; if (l.at[mid] <= v) lo = mid; else hi = mid - 1 }
	names[a] = l.name[lo] ?? path.basename(m.file)
}
fs.writeFileSync(path.join(dir, 'names.json'), JSON.stringify(names))
console.log(dir, heaps.length, 'profiles', addresses.size, 'addresses', Object.keys(names).length, 'named')
