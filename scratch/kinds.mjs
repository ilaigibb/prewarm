// kinds.mjs <dir> [peak|number]...: live memory split by the container that holds it, by typed arena, and by query cache.
import fs from 'node:fs'
import path from 'node:path'
const [dir, ...which] = process.argv.slice(2), names = JSON.parse(fs.readFileSync(path.join(dir, 'names.json'), 'utf8'))
const heaps = fs.readdirSync(dir).filter((f) => f.endsWith('.heap')).sort()
for (const w of which.length ? which : ['peak']) {
	const file = w === 'peak' ? heaps.at(-1) : `${w.padStart(3, '0')}.heap`, text = fs.readFileSync(path.join(dir, file), 'utf8'), rate = Number(text.match(/heap_v2\/(\d+)/)[1]), m = new Map()
	let all = 0
	for (const block of text.split('MAPPED_LIBRARIES:')[0].split('\n@ ').slice(1)) {
		const [stack, ...lines] = block.split('\n'), t = lines.find((l) => /^\s+t\*:/.test(l))?.match(/t\*: (\d+): (\d+)/)
		if (!t || t[1] === '0') continue
		const bytes = Number(t[2]), real = bytes / (1 - Math.exp(-bytes / Number(t[1]) / rate)), f = stack.trim().split(' ').map((a) => names[a] ?? '?')
		const arena = f.slice(0, 14).find((x) => x.includes('rustc_arena::')), cache = f.slice(0, 16).find((x) => /query::caches::|vec_cache|try_execute_query|QueryState|ActiveKey/.test(x)), llvm = f.find((x) => /^(llvm::|\(anonymous namespace\)|LLVM|std::_)/.test(x))
		const graph = f.slice(0, 16).find((x) => /dep_graph|DepNode|DepGraph/.test(x)), intern = f.slice(0, 14).find((x) => /CtxtInterners|intern_|Interner|mk_args|mk_type_list|TyCtxt>::mk_/.test(x))
		const kind = llvm ? 'LLVM' : arena?.includes('DroplessArena') ? `dropless arena${intern ? ' (interned types)' : ''}` : arena ? `arena ${arena.match(/TypedArena<(.*?)>>?::/)?.[1] ?? arena}` : graph && !/try_execute_query/.test(graph) ? `dependency graph: ${graph}` : intern ? 'interner tables' : cache && f.indexOf(cache) < 9 ? `query cache ${cache}` : 'other heap'
		m.set(kind, (m.get(kind) ?? 0) + real); all += real
	}
	console.log(`\n${dir} ${file}: ${(all / 2 ** 20).toFixed(0)} MB`)
	for (const [k, v] of [...m].sort((a, b) => b[1] - a[1]).slice(0, 48)) if (v > 3e6) console.log(`${(v / 2 ** 20).toFixed(0).padStart(6)} MB  ${k.replace(/rustc_middle::|rustc_data_structures::|rustc_query_impl::/g, '').slice(0, 220)}`)
}
