import assert from 'node:assert/strict'
import test from 'node:test'
import { runInNewContext } from 'node:vm'
import ts from 'typescript'
import { launcherScript, statements } from './launcher-source.mjs'
import { t } from '../src/i18n.ts'
import { runtimePlan } from '../src/runtimePlan.ts'

const names = [
  'tx', 'esc', 'larpRootDir', 'openRuntimeFolder', 'updateMenu', 'checkForUpdates', 'showPreviousVersions',
  'installUpdate', 'runRunnerAction', 'runnerBlocked', 'editRunner', 'saveConfig', 'settingValue', 'reviewLauncherImport',
]
const functions = statements.filter(n => ts.isFunctionDeclaration(n) && names.includes(n.name.text))
assert.equal(functions.length, names.length)
const script = launcherScript(functions.map(n => n.getText().replace(/^export /, '')).join('\n'))

function fixture() {
  const calls = []
  const config = {
    paths: { larpExe: '/install/vodka.exe', gameDir: '/game' },
    linux: { runner: 'proton', wine: '', pins: { frame_generation: 'off' } },
  }
  const platform = {
    updateMode: 'manual', archive: 'vodka-linux-x86_64.tar.gz', profile: false, agility: false,
    runnerChoices: ['proton', 'wine'], actions: ['checkSetup', 'installCompiler'],
    pickers: [['gameDir', 'fileOrDirectory'], ['wine', 'file'], ['proton', 'directory']],
    runtimeDir: '/install', core: config.paths.larpExe, messages: [],
  }
  const s = {
    calls, config, boot: { config, platform, appVersion: '1' }, t, structuredClone, icons: {},
    values: { frame_generation: '2x' }, pendingSettingWrites: {}, savingCount: 0, configQueue: Promise.resolve(),
    updateSyncPill() {}, flashSaved() {}, updateChrome() {}, redraw() {}, flushPendingWrites() {},
    reportSaveFailure(error) { calls.push(['failure', error]) },
    setupChecks: [], setupReport: {}, isBusyProcess: () => false,
    runnerLabels: { wine: 'Wine executable' }, pinKeys: ['frame_generation'],
    invoke: async (key, args) => { calls.push([key, args]) },
  }
  runInNewContext(script, s)
  return s
}

test('System opens the selected component or root by ID and never asks for a directory', async () => {
  const s = fixture()
  await s.openRuntimeFolder('dlss')
  await s.openRuntimeFolder('')
  assert.deepEqual(structuredClone(s.calls), [
    ['open_runtime_folder', { larpExe: '/install/vodka.exe', id: 'dlss' }],
    ['open_runtime_folder', { larpExe: '/install/vodka.exe', id: null }],
  ])
})

test('manual releases exclude updater calls and Agility even with a stale catalog', async () => {
  const s = fixture()
  assert.match(s.updateMenu(), /vodka-linux-x86_64\.tar\.gz[^]*data-link="releases"/)
  assert.doesNotMatch(s.updateMenu(), /check-update|previous-versions/)
  await s.checkForUpdates(false)
  await s.checkForUpdates(true)
  await s.showPreviousVersions()
  await s.installUpdate('0.7.0')
  assert.deepEqual(s.calls, [])
  const catalog = [{ id: 'agility' }, { id: 'sdl' }]
  const plan = runtimePlan(catalog, undefined, {}, false)
  assert.deepEqual([...plan.recommended, ...plan.optional].map(pkg => pkg.id), ['sdl'])
  s.boot.platform.updateMode = 'automatic'
  assert.match(s.updateMenu(), /check-update[^]*previous-versions/)
  assert.deepEqual(runtimePlan(catalog, undefined, {}).recommended, catalog)
})

test('dry check, denied consent, confirmed install and failed recheck stay distinct', async () => {
  const s = fixture()
  s.checkSetup = async c => s.calls.push(['dry', c])
  s.installCompiler = async (consent, c) => {
    s.calls.push(['installer', consent, c])
    return { installed: 'ok', recheck: { Err: 'Select the Wine executable' } }
  }
  s.backendText = String
  s.confirmAction = async () => false
  await s.runRunnerAction('check')
  assert.equal(s.setupReport.current.error, false)
  await s.runRunnerAction('compiler')
  assert.deepEqual(s.calls, [['dry', s.config]])
  s.confirmAction = async () => true
  await s.runRunnerAction('compiler')
  assert.deepEqual(s.calls[1], ['installer', true, s.config])
  assert.equal(s.setupReport.current.error, true)
  assert.match(s.setupReport.current.details, /installed.*Wine/)
  s.runtimeBusy = true
  await s.runRunnerAction('compiler')
  assert.equal(s.calls.length, 2)
})

test('Wine uses an unfiltered file picker, with validation before a durable runner edit', async () => {
  const s = fixture()
  s.open = async options => {
    assert.equal(options.directory, false)
    assert.equal(options.filters, undefined)
    return '/usr/bin/wine'
  }
  await s.runRunnerAction('wine')
  assert.deepEqual(s.calls.map(([key]) => key), ['check_path', 'save_config'])
  assert.equal(s.config.linux.wine, '/usr/bin/wine')
  await s.editRunner('runner', 'wine')
  assert.equal(s.config.linux.runner, 'wine')
  s.invoke = async () => { throw new Error('read-only') }
  await assert.rejects(s.editRunner('runner', 'proton'), /read-only/)
  assert.equal(s.config.linux.runner, 'wine')
  assert.equal(s.setupBusy, null)
})

test('releasing a pin restores the previous value without a title settings write', async () => {
  const s = fixture()
  assert.equal(s.settingValue('frame_generation'), 'off')
  await s.editRunner('frame_generation', '')
  assert.equal(s.settingValue('frame_generation'), '2x')
  assert.deepEqual(s.calls.map(([key]) => key), ['save_config'])
})

test('cancelling both import choices leaves the prior settings pending', async () => {
  const s = fixture()
  s.boot.platform.importPath = '/config/vodka/launcher.json'
  s.confirmAction = async () => false
  await s.reviewLauncherImport()
  assert.equal(s.calls.length, 0)
  assert.match(s.boot.notice, /Restart/)
  s.importLauncherSettings = async accept => s.calls.push(['import', accept])
  s.invoke = async () => structuredClone(s.boot)
  s.setLanguage = async () => {}
  s.confirmAction = async () => true
  await s.reviewLauncherImport()
  assert.deepEqual(s.calls, [['import', true]])
})
