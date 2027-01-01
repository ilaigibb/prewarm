// ideas.mjs <dir> [profile]: how much of the live memory each idea could free, counted from call stacks. An allocation counts once, for the first idea that fits.
import fs from 'node:fs'
import path from 'node:path'
const dir = process.argv[2], names = JSON.parse(fs.readFileSync(path.join(dir, 'names.json'), 'utf8')), heaps = fs.readdirSync(dir).filter((f) => f.endsWith('.heap')).sort()
const file = process.argv[3] ? `${process.argv[3].padStart(3, '0')}.heap` : heaps.at(-1), text = fs.readFileSync(path.join(dir, file), 'utf8'), rate = Number(text.match(/heap_v2\/(\d+)/)[1])
const m = new Map(), mir = new Map(), live = []
let all = 0
const add = (m, k, v) => m.set(k, (m.get(k) ?? 0) + v)
for (const block of text.split('MAPPED_LIBRARIES:')[0].split('\n@ ').slice(1)) {
	const [stack, ...lines] = block.split('\n'), t = lines.find((l) => /^\s+t\*:/.test(l))?.match(/t\*: (\d+): (\d+)/)
	if (!t || t[1] === '0') continue
	const bytes = Number(t[2]), v = bytes / (1 - Math.exp(-bytes / Number(t[1]) / rate)), f = stack.trim().split(' ').map((a) => names[a] ?? '?'), s = f.join('\n'), near = f.slice(0, 18).join('\n')
	all += v
	if (/\n(llvm::|LLVM)/.test(s)) { add(m, 'LLVM', v); continue }
	const dropless = /DroplessArena/.test(near), q = s.match(/query_vtables::(\w+)::/)?.[1] ?? ''
	const table = near.match(/RawTable<[^\n]*reserve_rehash/)?.[0] ?? ''
	const idea = /WithDepNode/.test(table) ? '1a trait selection and evaluation caches (plain caches, safe to empty)'
		: table && /type_op_|normalize_canonicalized|implied_outlives|dropck_outlives|check_coroutine_obligations|method_autoderef/.test(q) ? '1b tables of queries only the checking half asks'
		: /type_op_|normalize_canonicalized|implied_outlives|check_coroutine_obligations/.test(q) && !dropless ? '1c their results (own arenas)'
		: /resolver_for_lowering/.test(q) && !dropless ? '1d name resolution data'
		: q === 'region_scope_tree' ? '1e scope trees'
		: q === 'evaluate_obligation' && table ? 'x  evaluate_obligation table (machine code may ask again)'
		: /mir_shims/.test(q) || (/mir::Body|BasicBlockData|rustc_mir_(transform|build|dataflow)|rustc_borrowck|mir_built|mir_promoted|mir_drops|optimized_mir|mir_for_ctfe/.test(near + q) && !dropless) ? '2  MIR on the heap, free once its last piece of machine code is made'
		: dropless ? 'x  shared arena (types and small results), cannot be freed in parts' : /typeck/.test(q) ? 'x  typeck results (the incremental cache writes them at the end)' : table ? 'x  other query tables' : 'x  everything else'
	add(m, idea, v)
	if (idea[0] === '2') add(mir, `${q || '-'} < ${f.find((x) => /rustc_(mir|borrowck|metadata|middle::mir|monomorph)/.test(x) && !/query_vtables/.test(x))?.replace(/\[[0-9a-f]+\]/g, '').slice(0, 120)}`, v)
}
const show = (m, n) => { for (const [k, v] of [...m].sort((a, b) => b[1] - a[1]).slice(0, n)) console.log(`${(v / 2 ** 20).toFixed(0).padStart(6)} MB ${((v / all) * 100).toFixed(1).padStart(5)}%  ${k}`) }
console.log(`\n${dir} ${file}: ${(all / 2 ** 20).toFixed(0)} MB`); show(m, 30)
if (process.argv[4]) { console.log('\nMIR:'); show(mir, 22) }
