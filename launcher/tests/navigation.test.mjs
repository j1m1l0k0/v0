import assert from 'node:assert/strict'
import { posix } from 'node:path'
import test from 'node:test'
import { runInNewContext } from 'node:vm'
import ts from 'typescript'
import { launcherScript, modules, statements } from './launcher-source.mjs'

test('launcher modules have no import cycles and pages never import the shell', () => {
  const graph = new Map()
  for (const file of modules) {
    const imports = file.statements.filter(ts.isImportDeclaration)
      .map(node => node.moduleSpecifier.text)
      .filter(path => path.startsWith('.') && !path.endsWith('.css'))
      .map(path => posix.join(posix.dirname(file.fileName), path.replace(/\.ts$/, '') + '.ts'))
    graph.set(file.fileName, imports)
    if (file.fileName.startsWith('pages/')) {
      assert.ok(!imports.includes('shell.ts') && !imports.includes('main.ts'), file.fileName)
    }
  }
  const visited = new Set()
  function visit(name, stack) {
    if (visited.has(name)) return
    assert.ok(!stack.includes(name), [...stack, name].join(' -> '))
    for (const dependency of graph.get(name) ?? []) visit(dependency, [...stack, name])
    visited.add(name)
  }
  for (const name of graph.keys()) visit(name, [])
})

const names = ['selectTab', 'normalizeTab', 'runAction', 'renderPane', 'applySetupFix']
const handlers = statements.filter(node => ts.isFunctionDeclaration(node) && names.includes(node.name.text))
assert.equal(handlers.length, names.length)
const registry = statements.find(node => ts.isVariableStatement(node) &&
  node.declarationList.declarations[0].name.getText() === 'pages')
const script = launcherScript([registry, ...handlers].map(node => node.getText()).join('\n') + '\nObject.keys(pages)')

function fixture() {
  const calls = []
  const canvas = { scrollTop: 120, classList: { toggle: (_, active) => { canvas.logs = active } } }
  const pane = { setAttribute: (key, value) => { pane[key] = value } }
  const page = label => ({ render: () => label })
  const state = {
    tab: 'Play', icons: {}, canvas, pane, calls,
    playPage: page('play'), settingsPage: page('settings'), savesPage: page('saves'),
    modsPage: page('mods'), systemPage: page('system'), logsPage: page('logs'),
    pathStates: { dataDir: { state: 'ok' } },
    el(id) {
      if (id === 'canvas') return canvas
      if (id === 'pane') return pane
      return { focus: () => calls.push('focus ' + id), scrollIntoView: () => calls.push('scroll ' + id) }
    },
    updateChrome() {},
    refreshPcChecks: () => calls.push('checks'),
    refreshRuntimes: () => calls.push('runtimes'),
    refreshSaveSources: () => calls.push('saves'),
  }
  const ids = runInNewContext(script, state)
  assert.deepEqual([...ids], ['Play', 'Settings', 'Saves', 'Mods', 'System', 'Logs'])
  for (const id of ids) assert.equal(state.normalizeTab(id), id)
  return state
}

test('legacy links focus the new tab and reveal the right System section', () => {
  const s = fixture()
  s.selectTab('Runtimes', true)
  assert.equal(s.pane.innerHTML, 'system')
  assert.equal(s.pane['aria-labelledby'], 'tab-System')
  assert.deepEqual(s.calls.splice(0), ['checks', 'runtimes', 'focus tab-System', 'scroll runtime-section'])
  s.canvas.scrollTop = 600
  s.selectTab('Setup', true)
  assert.equal(s.canvas.scrollTop, 0)
  assert.deepEqual(s.calls.splice(0), ['focus tab-System'])
  s.selectTab('Console', true)
  assert.equal(s.pane.innerHTML, 'logs')
  assert.equal(s.canvas.logs, true)
  assert.deepEqual(s.calls, ['focus tab-Logs'])
})

test('import shortcut opens Saves without running PC or runtime checks', async () => {
  const s = fixture()
  s.tab = 'Settings'
  await s.runAction('show-saves')
  assert.equal(s.pane.innerHTML, 'saves')
  assert.deepEqual(s.calls, ['saves', 'focus saves-heading', 'scroll saves-heading'])
})

test('finishing a PC fix unlocks imports if the player switched to Saves', async () => {
  const s = fixture()
  const fix = Promise.withResolvers()
  s.setupResults = {}
  s.invoke = () => fix.promise
  s.selectTab('System')
  const done = s.applySetupFix('pagefile')
  s.selectTab('Saves')
  assert.equal(s.setupBusy, 'pagefile')
  s.pane.innerHTML = 'locked'
  fix.resolve('done')
  assert.equal(await done, true)
  assert.equal(s.setupBusy, null)
  assert.equal(s.pane.innerHTML, 'saves')
})
