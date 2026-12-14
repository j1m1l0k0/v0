import assert from 'node:assert/strict'
import test from 'node:test'
import { Script } from 'node:vm'
import ts from 'typescript'
import { launcherScript, modules, statements } from './launcher-source.mjs'
import { pathsReady, pathFields } from '../src/controls.ts'

const setup = modules.filter(file => ['pages/first-run.ts', 'pages/settings-launcher-rows.ts'].includes(file.fileName))
const shared = ['requiredSetupFailure', 'saveConfig', 'refreshReady', 'isBusyProcess', 'esc', 'renderSwitch', 'slotCount', 'tx']
const source = [...setup.flatMap(file => [...file.statements].filter(n => !ts.isImportDeclaration(n))),
  ...statements.filter(n => ts.isFunctionDeclaration(n) && shared.includes(n.name.text))]
const script = new Script(launcherScript(source.map(n => n.getText().replace(/^export /, '')).join('\n')))

function fixture() {
  const buttons = [{ disabled: false }, { disabled: false }]
  const paths = { gameDir: '/games/title', larpExe: '/app/core', dataDir: '/current', cacheDir: '/cache' }
  const calls = []
  const elements = {}
  const state = {
    boot: { firstRun: true }, config: { paths, rememberWindowState: true }, tab: 'Play',
    firstRunPending: true, setupBusy: null, setupResults: {}, setupChecks: [{ title: 'Driver', status: 'bad' }],
    calls, buttons, elements, pathsReady, pathFields, icons: { check: '✓', setup: '', folder: '', shaders: '' },
    ready: true, pathStates: Object.fromEntries(Object.keys(paths).map(k => [k, { state: 'ok', detail: 'Ready' }])),
    saveSources: [{ label: 'Source <1>', dataDir: '/source', newest: 42, slots: 2 }],
    configQueue: Promise.resolve(), savingCount: 0, updateRevision: 0, structuredClone,
    t: (key, ...args) => key.replace(/\{(\d+)\}/g, (_, pos) => String(args[pos])),
    backendText: String, saveDate: String, shadersReady: () => false, el: id => elements[id], updateChrome() {}, renderPane() {},
    updateSyncPill() {}, flashSaved() {}, updateFactsBar() {}, reportSaveFailure: error => state.setNotice(error, true),
    setNotice(text, error = false) { state.notice = text ? { text: String(text), error } : undefined },
    document: {
      createElement() { return { setAttribute() {}, remove() {} } },
      body: { append(el) { state.toast = el } }, querySelectorAll: () => buttons,
    },
    window: { setTimeout() {} },
    invoke(cmd, args) { calls.push([cmd, args]) },
  }
  script.runInNewContext(state)
  state.click = (onboard, attrs = {}) => state.runFirstRunAction({ dataset: { onboard, ...attrs } }, state.pick, state.prepare)
  return state
}

test('first install keeps optional steps on Play without blocking it or requiring PC fixes', async () => {
  const s = fixture()
  assert.equal(s.showFirstRun(), true)
  assert.equal(s.firstRunReady(), true)
  assert.equal(s.firstRunPlayHint(), 'Finish setup to play')
  assert.equal(s.firstRunSubtitle(), 'VODKA finds most things on its own.')
  const html = s.renderFirstRunSetup()
  assert.equal(html.match(/<li /g).length, 4)
  assert.equal(html.match(/aria-current="step"/g).length, 1)
  assert.match(html, /Source &lt;1&gt;/)
  assert.match(html, /data-tab="System"/)
  assert.doesNotMatch(html, /choose-core|setup-prepare|Version |minutes/)
  await s.click('skip')
  assert.match(s.renderFirstRunSetup(), /Skipped. Import later from Saves./)
  assert.match(s.renderFirstRunSetup(), /setup-prepare/)
  s.prepare = async kind => { s.process = { kind, active: true } }
  await s.click('prepare')
  assert.match(s.renderFirstRunSetup(), /Preparation continues after setup/)
  await s.click('finish')
  assert.equal(s.showFirstRun(), false)
  assert.equal(s.process.active, true)
  assert.deepEqual(s.calls.map(([command]) => command), ['save_config'])
})

test('only missing required paths start setup on an existing install and version follows validation', async () => {
  const s = fixture()
  s.firstRunPending = s.ready = s.boot.firstRun = false
  let valid = true
  s.invoke = async (cmd, args) => {
    if (cmd === 'inspect_game_dir') return '1.2.3.4'
    if (args.key === 'larpExe' && !valid) throw 'Missing core'
  }
  await s.refreshReady()
  assert.equal(s.showFirstRun(), false)
  valid = false
  await s.refreshReady()
  assert.equal(s.firstRunReady(), false)
  assert.match(s.renderFirstRunSetup(), /choose-core/)
  valid = true
  await s.refreshReady()
  assert.equal(s.firstRunReady(), true)
  assert.match(s.renderFirstRunSetup(), /Version 1.2.3.4/)
  assert.doesNotMatch(s.renderFirstRunSetup(), /choose-core/)
  s.pick = async () => { s.setNotice('Invalid <folder>', true); return false }
  await s.click('gameDir')
  assert.match(s.renderFirstRunSetup(), /Invalid &lt;folder&gt;/)
  assert.equal(s.notice, undefined)
  assert.equal(s.setupBusy, null)
  s.invoke = async cmd => { if (cmd === 'inspect_game_dir') throw 'Missing files' }
  await s.refreshReady()
  assert.equal(s.firstRunReady(), false)
  assert.doesNotMatch(s.renderFirstRunSetup(), /Version 1.2.3.4|setup-import/)
})

test('only a successful shared import for the current destination advances setup', async () => {
  const s = fixture()
  const args = { source: '/source', destination: '/current' }
  const calls = []
  s.importSaveSource = async src => { calls.push(src); return null }
  await s.click('import', { ...args, destination: '/stale' })
  await s.click('import', { ...args, source: '/missing' })
  assert.equal(calls.length, 0)
  await s.click('import', args)
  assert.deepEqual(calls, [s.saveSources[0]])
  assert.doesNotMatch(s.renderFirstRunSetup(), /setup-prepare/)
  s.importSaveSource = async () => {
    s.setupResults['saves:["/current","/source"]'] = 'Save files changed'
    s.setNotice('Save files changed', true)
    return null
  }
  await s.click('import', args)
  assert.match(s.renderFirstRunSetup(), /Save files changed/)
  s.importSaveSource = async () => ({ slots: 2, backupId: null })
  await s.click('import', args)
  assert.match(s.renderFirstRunSetup(), /Imported 2 slots./)
  assert.doesNotMatch(s.renderFirstRunSetup(), /backup was kept|Save files changed/)
  s.config.paths.dataDir = '/different'
  assert.doesNotMatch(s.renderFirstRunSetup(), /setup-prepare/)
  const deferred = Promise.withResolvers()
  s.importSaveSource = () => deferred.promise
  const done = s.click('import', { ...args, destination: '/different' })
  s.config.paths.dataDir = '/new'
  deferred.resolve({ slots: 2, backupId: 'backup' })
  await done
  assert.doesNotMatch(s.renderFirstRunSetup(), /setup-prepare/)
})

test('a failed window preference write rolls back and never leaks into a queued save', async () => {
  const s = fixture()
  const input = s.elements['launcher-rememberWindowState'] = { checked: false }
  const snapshots = []
  s.invoke = async (cmd, { config }) => {
    assert.equal(cmd, 'save_config')
    snapshots.push(config.rememberWindowState)
    if (snapshots.length === 1) throw 'Read-only'
  }
  const first = s.setWindowPreference(input)
  assert.equal(input.disabled, true)
  await Promise.all([first, s.saveConfig()])
  assert.deepEqual(snapshots, [false, true])
  assert.equal(input.checked, true)
  assert.equal(input.disabled, false)
  assert.equal(s.notice.text, 'Read-only')
  input.checked = false
  await s.setWindowPreference(input)
  assert.equal(s.config.rememberWindowState, false)
  assert.doesNotMatch(s.renderLauncherRows(), / checked/)
  delete s.config.rememberWindowState
  assert.match(s.renderLauncherRows(), / checked/)
})

test('shortcut actions wait for pending settings, prevent double clicks and report every native outcome', async () => {
  const s = fixture()
  const flush = Promise.withResolvers()
  const calls = []
  s.createDesktopShortcut = async () => { calls.push('create'); return 'created' }
  const creating = s.editShortcut('create', () => flush.promise)
  assert.ok(s.buttons.every(b => b.disabled))
  await s.editShortcut('remove', () => {})
  assert.equal(calls.length, 0)
  flush.resolve()
  await creating
  assert.deepEqual(calls, ['create'])
  assert.equal(s.toast.textContent, 'Shortcut "VODKA" created on the desktop')
  s.createDesktopShortcut = async () => 'updated'
  await s.editShortcut('create', () => {})
  assert.equal(s.toast.textContent, 'Shortcut "VODKA" updated on the desktop')
  for (const [result, expected] of [['removed', 'Desktop shortcut removed'], ['absent', 'No quick-play shortcut found']]) {
    s.removeDesktopShortcut = async () => result
    await s.editShortcut('remove', () => {})
    assert.equal(s.toast.textContent, expected)
  }
  s.removeDesktopShortcut = async () => { throw 'Permission denied' }
  await s.editShortcut('remove', () => {})
  assert.equal(s.notice.text, 'Permission denied')
  assert.ok(s.buttons.every(b => !b.disabled))
})
