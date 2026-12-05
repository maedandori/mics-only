import assert from 'node:assert/strict'
import {existsSync, readdirSync, readFileSync, statSync} from 'node:fs'
import {join} from 'node:path'

const v = process.argv[2]
assert.ok(v, 'Version argument required')
const root = join('www', `vue-v${v}`)

assert.ok(existsSync(join(root, 'index.html')), 'Vue index missing')
for (const page of ['change-schedule.html', 'status-colors.html', 'change-aliases.html']) {
  assert.ok(existsSync(join(root, page)), `Original template page missing: ${page}`)
}
for (const file of ['change-aliases.json', 'status-colors.json']) {
  assert.ok(existsSync(join(root, 'data', file)), `Settings JSON missing: ${file}`)
}
assert.ok(readdirSync(join(root, 'assets')).some(f => f.endsWith('.js')), 'Vue JS asset missing')
assert.ok(readdirSync(join(root, 'assets')).some(f => f.endsWith('.css')), 'Template CSS asset missing')
assert.ok(existsSync(join(root, 'js', 'vanilla-runtime.js')), 'Native JS runtime missing')

const layoutCss = join(root, 'css', 'tailwind-generated.css')
assert.ok(existsSync(layoutCss) && statSync(layoutCss).size >= 4000, 'Machine grid CSS missing from current release')
assert.ok(existsSync(join(root, 'assets', 'compiled-expressions.js')), 'Precompiled template expressions missing')

const schedule = readFileSync(join(root, 'js', 'change-schedule-app.js'), 'utf8')
assert.match(schedule, /if \(!item\.types\.length\) continue/, 'Original event-only schedule filtering is missing')
assert.doesNotMatch(schedule, /if \(!item\.types\.length && !drying\) continue/, 'Drying-only non-event rows were reintroduced')
assert.match(schedule, /isDryingChange\(r,item\.types,state\.aliasCfg,prevRow\)/, 'Drying tag is not gated by mold/color events')

const common = readFileSync(join(root, 'js', 'common.js'), 'utf8')
assert.ok(common.includes("types.push('刻印確認')"), 'Stamp confirmation is missing')
assert.ok(common.includes("if (nextStamp) types.push('刻印確認');"), 'Wrong stamp confirmation: must check the NEXT product only')
assert.ok(!common.includes("if (prevStamp || nextStamp) types.push('刻印確認');"), 'Stamp inherited from previous mold again')
assert.ok(common.includes('isDryingChange'), 'Drying transition helper is missing')
assert.ok(common.includes('machineAnimationEffect'), 'Local alias JSON animation matching absent')

const aliasPage = readFileSync(join(root, 'js', 'change-aliases-app.js'), 'utf8')
assert.ok(aliasPage.includes("id: 'animation'"), 'Status animation tab is absent')
assert.ok(aliasPage.includes('const animationReadOnly = true'), 'Local animation editing must stay read-only')

const dashboard = readFileSync(join(root, 'js', 'dashboard-app.js'), 'utf8')
assert.ok(dashboard.includes('mics-node-anim-blink'), 'Full-node status animation is absent')
assert.ok(!dashboard.includes('extractDryingMold(m,state.aliasCfg)'), 'Drying tag still permanently shown on each mold')
assert.ok(dashboard.includes("new EventSource('/api/live')"), 'Dashboard live JSON stream missing')
assert.ok(dashboard.includes("fetch('/api/json-versions'"), 'Local JSON version watchdog missing from dashboard')
assert.ok(schedule.includes("fetch('/api/json-versions'"), 'Local JSON version watchdog missing from schedule')
assert.ok(dashboard.includes('queueMicrotask(()=>void load())'), 'Busy dashboard must replay missed updates')
assert.ok(schedule.includes("new EventSource('/api/live')"), 'Schedule live JSON stream missing')
assert.ok(schedule.includes('displayTypes: changeEventTags(r,item.types,state.aliasCfg,prevRow)'), '乾燥 and 刻印 tags missing from schedule 区分')
assert.ok(dashboard.includes('changeEventTags(metricsByMachine[m.machine_no].change.row,metricsByMachine[m.machine_no].change.types,state.aliasCfg,metricsByMachine[m.machine_no].change.prevRow)'), 'Machine node change tags missing')
assert.ok(schedule.includes('ev.displayTypes'), 'Schedule table is not using unified event tags')
assert.ok(dashboard.includes('refreshLocalSchedule'), 'Dashboard must refresh changed schedule JSON')
assert.ok(dashboard.includes('mics-next-compact') && dashboard.includes('次の金型'), 'Machine node missing compact next-change panel')
assert.ok(dashboard.includes('品番替え'), 'Local product-only change detection absent')
assert.ok(dashboard.includes('refreshLocalSchedule(true)'), 'SSE schedule update still throttled')
assert.ok(!dashboard.includes("from 'vue'"), 'Vue runtime reference remained')
