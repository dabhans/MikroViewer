// The TypeScript version of `mv-bench run`: the same files, queries and measurements.
import fs from 'node:fs'
import path from 'node:path'
import { LogStore } from '../../src/main/logs/store'
import { compileQuery } from '../../src/shared/logquery'
import { parseFirewallMessage } from '../../src/main/logs/firewall'
import { explainRecord } from '../../src/renderer/src/explain'
import type { LogEntry } from '../../src/shared/types'

const QUERIES = ['', 'action:drop,reject', 'src:192.168.88.0/24 service:https bytes:>1M', 'NOT type:session port:22,23,3389']

const median = (v: number[]): number => v.sort((a, b) => a - b)[Math.floor(v.length / 2)]

async function time<T>(reps: number, f: () => T | Promise<T>): Promise<[number, T]> {
  const times: number[] = []
  let last!: T
  for (let i = 0; i < reps; i++) {
    const t = performance.now()
    last = await f()
    times.push(performance.now() - t)
  }
  return [median(times), last]
}

const dir = process.argv[2]
const to = Date.now()
const out: string[] = []
const store = (): LogStore => new LogStore(path.join(dir, 'router'), () => {})
for (const q of QUERIES) {
  const c = compileQuery(q)
  if (!c.ok) throw new Error(c.error)
  const [ms, total] = await time(5, async () => (await store().query(c.predicate, 0, to, 10000)).total)
  out.push(JSON.stringify({ bench: 'query', query: q, ms: +ms.toFixed(1), total }))
}
const [loadMs, all] = await time(3, async () => {
  const all: LogEntry[] = []
  await store().forEach(() => true, 0, to, (b) => void all.push(...b))
  return all
})
if (process.argv[3] === 'dump') {
  console.log(all.slice(0, 20000).map(explainRecord).join('\n'))
  process.exit(0)
}
out.push(JSON.stringify({ bench: 'load-all', ms: +loadMs.toFixed(1), total: all.length }))
for (const q of QUERIES) {
  const [ms, n] = await time(5, () => {
    const c = compileQuery(q)
    if (!c.ok) throw new Error(c.error)
    let n = 0
    for (const e of all) if (c.predicate(e)) n++
    return n
  })
  out.push(JSON.stringify({ bench: 'filter-in-memory', query: q, ms: +ms.toFixed(1), total: n }))
}
const lines = fs.readFileSync(path.join(dir, 'lines.txt'), 'utf8').split('\n')
const [parseMs, parsed] = await time(5, () => lines.filter((l) => parseFirewallMessage(l) !== null).length)
out.push(JSON.stringify({ bench: 'parse-firewall', ms: +parseMs.toFixed(1), total: parsed }))
const sample = all.slice(0, 100000)
const [exMs, exN] = await time(5, () => sample.reduce((n, e) => n + explainRecord(e).length, 0))
out.push(JSON.stringify({ bench: 'explain', ms: +exMs.toFixed(1), total: exN }))
console.log(out.join('\n'))
