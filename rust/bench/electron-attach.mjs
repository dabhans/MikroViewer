// node electron-attach.mjs <port> <close: 0|1> <js expression>
// Evaluates an expression in the window of an Electron app that runs with --remote-debugging-port.
// close=1 closes the window normally afterwards, so Chromium saves the key safeStorage uses.
const [port, close, expr] = process.argv.slice(2)
const sleep = (ms) => new Promise((r) => setTimeout(r, ms))
let target
for (let i = 0; i < 75 && !target; i++) {
  try {
    target = (await (await fetch(`http://127.0.0.1:${port}/json/list`)).json()).find((t) => t.type === 'page')
  } catch {}
  if (!target) await sleep(200)
}
if (!target) throw new Error('no window')
const ws = new WebSocket(target.webSocketDebuggerUrl)
await new Promise((r) => ws.addEventListener('open', r))
let id = 0
const evaluate = (expression) => new Promise((resolve) => {
  const my = ++id
  const on = (ev) => { const m = JSON.parse(ev.data); if (m.id === my) { ws.removeEventListener('message', on); resolve(m.result) } }
  ws.addEventListener('message', on)
  ws.send(JSON.stringify({ id: my, method: 'Runtime.evaluate', params: { expression, awaitPromise: true, returnByValue: true } }))
})
for (let i = 0; i < 50 && (await evaluate('typeof window.api'))?.result?.value !== 'object'; i++) await sleep(200)
const r = await evaluate(expr)
console.log(JSON.stringify(r.result?.value ?? r))
if (close === '1') await evaluate('setTimeout(() => window.close(), 100); 1')
ws.close()
