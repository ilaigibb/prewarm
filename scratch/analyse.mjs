// analyse.mjs <dir> [profile number, or "peak"] [--top n] [--under text] : what holds the live memory in one profile.
// Prints the nearest named owners (the first frame that is no allocator or container), and every function by what is
// live below it.
import fs from 'node:fs'
import path from 'node:path'
const [dir, which = 'peak', ...rest] = process.argv.slice(2)
const option = (k) => { const i = rest.indexOf(k); return i < 0 ? undefined : rest[i + 1] }
const top = Number(option('--top') ?? 45), under = option('--under')
const names = JSON.parse(fs.readFileSync(path.join(dir, 'names.json'), 'utf8'))
const heaps = fs.readdirSync(dir).filter((f) => f.endsWith('.heap')).sort()
const file = which === 'peak' ? heaps.at(-1) : `${which.padStart(3, '0')}.heap`
const text = fs.readFileSync(path.join(dir, file), 'utf8'), rate = Number(text.match(/heap_v2\/(\d+)/)[1])
const noise = /^(_rjem|je_|prof_|malloc|calloc|realloc|posix_memalign|aligned_alloc|operator new|do_rallocx|imalloc|__rust|__rdl|<?alloc(\[|::)|<?hashbrown|<?core(\[|::)|<?std(\[|::)|<?smallvec|<?thin_vec|<?indexmap|<?rustc_index|<alloc|<&|<\(|<\[|llvm::allocate_buffer|llvm::SmallVectorBase|llvm::safe_malloc|llvm::BumpPtr|<rustc_arena|rustc_arena|<rustc_data_structures::(sharded|vec_cache|sync|fx|unord|marker)|rustc_data_structures::(sharded|vec_cache|sync|outline)|<rustc_middle::query::caches|<rustc_serialize|\?)/
const nearest = new Map(), total = new Map()
let all = 0
const add = (m, k, v) => m.set(k, (m.get(k) ?? 0) + v)
const tidy = (n) => n.replace(/::\{closure#\d+\}/g, '').replace(/\[[0-9a-f]{16}\]/g, '')
for (const block of text.split('MAPPED_LIBRARIES:')[0].split('\n@ ').slice(1)) {
	const [stack, ...lines] = block.split('\n'), m = lines.find((l) => /^\s+t\*:/.test(l))?.match(/t\*: (\d+): (\d+)/)
	if (!m || m[1] === '0') continue
	const count = Number(m[1]), bytes = Number(m[2]), real = bytes / (1 - Math.exp(-bytes / count / rate))
	const frames = stack.trim().split(' ').map((a) => tidy(names[a] ?? '?'))
	if (under && !frames.some((f) => f.includes(under))) continue
	all += real
	add(nearest, frames.find((f) => !noise.test(f)) ?? frames[0], real)
	for (const f of new Set(frames)) add(total, f, real)
}
const show = (m, title) => { console.log(`\n== ${title}`); for (const [k, v] of [...m].sort((a, b) => b[1] - a[1]).slice(0, top)) console.log(`${(v / 2 ** 20).toFixed(0).padStart(6)} MB ${((v / all) * 100).toFixed(1).padStart(5)}%  ${k.slice(0, 230)}`) }
console.log(`${dir} ${file}: ${(all / 2 ** 20).toFixed(0)} MB live${under ? ` under ${under}` : ''}`)
show(nearest, 'nearest owner'); show(total, 'everything below')
