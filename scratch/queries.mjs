// queries.mjs <dir> [profile]: live memory by the innermost query that made it, split into results kept and the query's own cache table.
import fs from 'node:fs'
import path from 'node:path'
const [dir, which = 'peak'] = process.argv.slice(2), names = JSON.parse(fs.readFileSync(path.join(dir, 'names.json'), 'utf8'))
const heaps = fs.readdirSync(dir).filter((f) => f.endsWith('.heap')).sort(), file = which === 'peak' ? heaps.at(-1) : `${which.padStart(3, '0')}.heap`
const text = fs.readFileSync(path.join(dir, file), 'utf8'), rate = Number(text.match(/heap_v2\/(\d+)/)[1]), made = new Map(), stage = new Map(), what = new Map()
let all = 0
const add = (m, k, v) => m.set(k, (m.get(k) ?? 0) + v)
for (const block of text.split('MAPPED_LIBRARIES:')[0].split('\n@ ').slice(1)) {
	const [stack, ...lines] = block.split('\n'), t = lines.find((l) => /^\s+t\*:/.test(l))?.match(/t\*: (\d+): (\d+)/)
	if (!t || t[1] === '0') continue
	const bytes = Number(t[2]), v = bytes / (1 - Math.exp(-bytes / Number(t[1]) / rate)), f = stack.trim().split(' ').map((a) => names[a] ?? '?'), s = f.join('\n')
	all += v
	const llvm = f.some((x) => /^(llvm::|LLVM)/.test(x))
	// The query whose provider runs, or whose own table grows (execute_query comes first then).
	const i = f.findIndex((x) => /query_vtables::\w+::/.test(x)), q = i < 0 ? '' : f[i].match(/query_vtables::(\w+)::(\w+)/)
	add(made, llvm ? 'LLVM' : q ? `${q[1]}${q[2] === 'invoke_provider_fn' ? '' : ' (its cache)'}` : /rustc_expand|rustc_resolve|rustc_parse|rustc_ast_lowering/.test(s) ? 'parse, expand, resolve, lower' : 'no query', v)
	add(stage, /collect_and_partition_mono_items/.test(s) ? 'listing functions' : /compile_codegen_unit|module_codegen/.test(s) ? 'MIR to LLVM' : llvm ? 'LLVM on its own threads' : /mir_borrowck/.test(s) ? 'borrow checking (and the MIR for it)' : /check_crate|typeck|coheren|check_well_formed/.test(s) ? 'type checking' : /rustc_expand|rustc_resolve|rustc_parse|rustc_ast_lowering/.test(s) ? 'parse, expand, resolve, lower' : /encode_metadata|encode_and_write/.test(s) ? 'metadata' : /passes::analysis|run_required_analyses/.test(s) ? 'other analysis' : 'rest', v)
	const top = f.slice(0, 22).join('\n')
	add(what, llvm ? 'LLVM' : /mir::Body|BasicBlockData|rustc_mir_|mir::(Statement|LocalDecl|Terminator)|rustc_borrowck/.test(top) ? 'MIR bodies and what MIR passes made' : /select::|evaluate|canonical|normaliz|ParamEnvAnd<traits|CanonicalQueryInput|obligation|type_op/i.test(top) ? 'trait solving: results and caches' : /CtxtInterners|intern_|mk_args|mk_type_list/.test(top) ? 'interned types' : /LayoutData|layout_of|fn_abi|FnAbi|mk_layout/.test(top) ? 'layouts and call ABIs' : /symbol_name/.test(top) ? 'symbol names' : /typeck|TypeckResults|writeback/.test(top) ? 'typeck results' : /rustc_hir|ast_lowering|rustc_ast|rustc_expand|rustc_resolve|rustc_parse/.test(top) ? 'AST, names, HIR' : /monomorphize|MonoItem|mono::/.test(top) ? 'function lists' : /dep_graph::(graph|serialized|edges|read_deps)|ReadsRecorder/.test(top) && !/RawTable/.test(top) ? 'dependency graph' : /query::caches|vec_cache|RawTable/.test(top) ? 'other query tables' : 'rest', v)
}
const show = (m, title, n) => { console.log(`\n== ${title}`); for (const [k, v] of [...m].sort((a, b) => b[1] - a[1]).slice(0, n)) console.log(`${(v / 2 ** 20).toFixed(0).padStart(6)} MB ${((v / all) * 100).toFixed(1).padStart(5)}%  ${k}`) }
console.log(`${dir} ${file}: ${(all / 2 ** 20).toFixed(0)} MB live`)
show(stage, 'made in', 12); show(what, 'what it is (guessed from the call stacks)', 16); show(made, 'by innermost query', 60)
