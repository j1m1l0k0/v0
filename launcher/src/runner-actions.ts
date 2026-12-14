import { invoke } from '@tauri-apps/api/core'
import { open } from '@tauri-apps/plugin-dialog'
import { checkSetup, importLauncherSettings, installCompiler } from './api/platform'
import { backendText } from './backend-text'
import { confirmAction } from './confirm'
import { setLanguage, t } from './i18n'
import { flushPendingWrites } from './pages/settings'
import { refreshPcChecks } from './pages/system'
import { changePath } from './paths'
import { saveConfig } from './persistence'
import { state } from './state'
import type { Bootstrap, LinuxOptions } from './types'
import { esc } from './ui'
import { views } from './views'
import { runnerLabels, runnerBlocked, setupReport, pinKeys, type Pin, type RunnerPath } from './runner-settings'
import { tx } from './render'

function redraw(focus?: string): void {
  const expanded = document.querySelector<HTMLDetailsElement>('#runner-paths')?.open
  const pins = document.querySelector<HTMLDetailsElement>('.runner-pins')?.open
  if (state.tab === 'Settings') views.refreshSettingsViewPreservingFocus()
  else if (state.tab === 'Play' || state.tab === 'System') views.renderPane()
  else views.updateChrome()
  const paths = document.querySelector<HTMLDetailsElement>('#runner-paths')
  const overrides = document.querySelector<HTMLDetailsElement>('.runner-pins')
  if (paths && expanded && focus !== 'runner') paths.open = true
  if (overrides && pins) overrides.open = true
  if (focus && document.activeElement === document.body) document.getElementById('runner-' + focus)?.focus({ preventScroll: true })
}

export async function editRunner(key: string, value: string): Promise<void> {
  if (runnerBlocked() || !state.config.linux) return
  state.setupBusy = 'runner-edit'
  views.updateChrome()
  try {
    await flushPendingWrites()
    const next = structuredClone(state.config.linux)
    if (key === 'runner' && state.boot.platform.runnerChoices.includes(value as LinuxOptions['runner'])) {
      next.runner = value as LinuxOptions['runner']
    } else if (Object.hasOwn(runnerLabels, key)) {
      await invoke('check_path', { key, path: value })
      next[key as RunnerPath] = value
    } else if (pinKeys.includes(key as Pin)) {
      if (value) next.pins[key as Pin] = value
      else delete next.pins[key as Pin]
    } else return
    await saveConfig('Runner', { key: 'linux', value: next })
    setupReport.current = undefined
    state.setupChecks = state.setupChecks.filter(c => c.id !== 'setup')
  } finally {
    state.setupBusy = null
    redraw(key)
  }
}

export async function runRunnerAction(action: string): Promise<void> {
  if (runnerBlocked() || !state.config.linux) return
  const facts = state.boot.platform
  if (action === 'repair' && facts.runtimeDir) {
    await changePath('larpExe', facts.core)
    return
  }
  const picker = facts.pickers.find(([key]) => key === (action === 'gameFile' ? 'gameDir' : action))
  if (picker) {
    const game = action === 'gameFile'
    const current = game ? state.config.paths.gameDir : state.config.linux[action as RunnerPath]
    const choice = await open({ directory: picker[1] === 'directory', multiple: false, defaultPath: current || undefined,
      filters: game ? [{ name: t('Game executable'), extensions: ['exe', 'EXE'] }] : undefined })
    if (typeof choice !== 'string' || runnerBlocked()) return
    if (game) await changePath('gameDir', choice)
    else await editRunner(action, choice)
    return
  }
  const compiler = action === 'compiler'
  if (compiler && facts.actions.includes('installCompiler')) {
    if (!await confirmAction(t('Microsoft shader compiler'), `<p>${tx('Review the Microsoft Windows SDK license before continuing.')}</p>
      <p>${tx('Download the compiler from Microsoft, verify both checksums and install it beside the VODKA core?')}</p>`, t('Download and install'))) return
  } else if (action !== 'check' || !facts.actions.includes('checkSetup')) return
  if (runnerBlocked()) return
  state.setupBusy = 'runner-check'
  setupReport.current = undefined
  redraw()
  let config = JSON.stringify(state.config)
  try {
    await flushPendingWrites()
    config = JSON.stringify(state.config)
    let message = ''
    if (compiler) {
      const result = await installCompiler(true, state.config)
      message = t('Shader compiler installed.') + ' '
      if (result.recheck && 'Err' in result.recheck) throw new Error(message + backendText(result.recheck.Err))
    } else await checkSetup(state.config)
    setupReport.current = { config, error: false, details: message + t('Files and runner found. Vulkan and gameplay are unverified.') }
  } catch (error) {
    setupReport.current = { config, error: true, details: backendText(String(error)) }
  } finally {
    state.setupBusy = null
    redraw()
    if (state.tab === 'System') void refreshPcChecks()
  }
}

export async function reviewLauncherImport(): Promise<void> {
  const facts = state.boot.platform
  const path = facts?.importPath
  if (!path) return
  const problem = facts.messages.find(([id]) => id === 'repairConfig')?.[1]
  const text = problem || t('Import your previous settings? The original file stays unchanged.')
  const accept = !problem && await confirmAction(t('Previous launcher settings'), `<p>${esc(text)}</p><bdi dir="ltr">${esc(path)}</bdi>`, t('Import settings'), t('More options'))
  if (!accept && !await confirmAction(t('Use new settings?'), `<p>${esc(problem || path)}</p><p>${tx('This skips the import and keeps the original file. Cancel to review it on the next start.')}</p>`, t('Use defaults'))) {
    state.boot.notice = t('Restart to review the previous settings before saving or playing.')
    return
  }
  await importLauncherSettings(accept)
  const startupStatus = state.boot.startupStatus
  state.boot = await invoke<Bootstrap>('bootstrap')
  state.boot.startupStatus ??= startupStatus
  state.firstRunPending = true
  state.config = structuredClone(state.boot.config)
  state.config.rememberWindowState ??= true
  await setLanguage(state.config.language, state.boot.systemLanguage)
}
