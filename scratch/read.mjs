// Reads what mem.rs logged: when a build committed the most, who did, and in which pass.
import fs from 'node:fs'

export const read = (file) => {
	const procs = new Map(), samples = []
	let end
	for (const l of fs.readFileSync(file, 'utf8').split('\n')) {
		const [kind, ...v] = l.split(' ')
		if (kind === 'S') samples.push({ at: +v[0], commit: +v[1], ram: +v[2], each: v.slice(3).map((e) => e.split(':').map(Number)) })
		if (kind === 'N' && !procs.has(+v[0])) procs.set(+v[0], { name: v[1], passes: [] })
		if (kind === 'B') procs.set(+v[1], { name: v[2], from: +v[0], passes: [] })
		if (kind === 'P') procs.get(+v[1]).passes.push({ to: +v[0], from: +v[0] - v[2] * 1000, name: v.slice(3).join(' ') })
		if (kind === 'X') Object.assign(procs.get(+v[1]), { to: +v[0], seconds: +v[2], peak: +v[3] })
		if (kind === 'E') end = { seconds: +v[0], cpu: +v[1], status: +v[2] }
	}
	return { procs, samples, ...end }
}
/** The passes running at a moment, outermost first. The one that holds all the others says nothing. */
export const phase = (proc, at) => proc.passes.filter((p) => p.name !== 'total' && p.from <= at && at <= p.to).sort((a, b) => b.to - b.from - (a.to - a.from)).map((p) => p.name).join(' > ') || (proc.passes.length ? 'between passes' : '')
const gb = (mb) => (mb / 1024).toFixed(2)
export const describe = (file) => {
	const { procs, samples, seconds, cpu } = read(file), start = samples[0].at
	const who = (s) => s.each.sort((a, b) => b[1] - a[1]).map(([pid, mb]) => `${procs.get(pid)?.name} ${gb(mb)}${phase(procs.get(pid), s.at) && ` (${phase(procs.get(pid), s.at)})`}`).join(', ')
	const top = samples.reduce((a, b) => (b.commit > a.commit ? b : a)), ram = Math.max(...samples.map((s) => s.ram))
	const lines = [`${seconds} s, ${cpu} s of CPU, peak ${gb(top.commit)} GB committed, ${gb(ram)} GB of RAM`, `  the peak, at ${((top.at - start) / 1000).toFixed(0)} s: ${who(top)}`]
	for (const [pid, p] of procs) {
		if (!(p.peak > 1000)) continue
		const own = samples.map((s) => ({ at: s.at, mb: s.each.find((e) => e[0] === pid)?.[1] ?? 0 })).filter((s) => s.mb)
		const most = own.reduce((a, b) => (b.mb > a.mb ? b : a))
		lines.push(`  ${p.name}: ${((p.from - start) / 1000).toFixed(0)}-${((p.to - start) / 1000).toFixed(0)} s, peak ${gb(p.peak)} GB in ${phase(p, most.at) || 'no pass'}`)
		const at = (t) => own.reduce((a, b) => (Math.abs(b.at - t) < Math.abs(a.at - t) ? b : a)).mb
		lines.push(`    ${p.passes.filter((x) => x.to - x.from >= 1000).sort((a, b) => a.from - b.from).map((x) => `${x.name} ${((x.to - x.from) / 1000).toFixed(1)} s ${gb(at(x.from))}->${gb(at(x.to))}`).join(' | ')}`)
	}
	// How long the build stayed near its most, so a short spike can be told from a plateau.
	for (const part of [0.9, 0.75, 0.5]) lines.push(`  over ${part * 100}% of the peak: ${((samples.filter((s) => s.commit > top.commit * part).length / samples.length) * seconds).toFixed(0)} s`)
	return lines.join('\n')
}
if (import.meta.main) for (const f of process.argv.slice(2)) console.log(`${f}: ${describe(f)}`)
