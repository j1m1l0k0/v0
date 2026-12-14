import { gameTabPathKeys, pathFields, pathsReady } from './controls'
import { setNotice } from './feedback'
import { t } from './i18n'
import { refreshBindings } from './pages/keybinds'
import { updateFactsBar } from './pages/play'
import { refreshSaveSources } from './pages/saves'
import { drawSettingsTabContent, flushPendingWrites } from './pages/settings'
import { refreshRuntimes } from './pages/system'
import { refreshSettings, saveConfig } from './persistence'
import { el, pathIndicator } from './render'
import { state, type CacheEdit } from './state'
import { type Paths } from './types'
import { views } from './views'
import { invoke } from '@tauri-apps/api/core'
import { open } from '@tauri-apps/plugin-dialog'

async function refreshReady(): Promise<void> {
  const allKeys: (keyof Paths)[] = ['gameDir', 'larpExe', 'dataDir', 'cacheDir', 'bindings', 'shaderReplace']
  const snapshot = allKeys.map(k => state.config.paths[k])

  const results = await Promise.allSettled(
    allKeys.map((key, i) => invoke<void>('check_path', { key, path: snapshot[i] })),
  )

  if (allKeys.some((k, i) => state.config.paths[k] !== snapshot[i])) return

  const wasReady = state.ready
  allKeys.forEach((key, i) => {
    const field = pathFields.find(f => f.key === key)!
    const raw = snapshot[i]
    const res = results[i]
    if (res.status === 'fulfilled') {
      if (field.optional && !raw) {
        state.pathStates[key] = { state: 'optional', detail: key === 'shaderReplace' ? 'Auto' : 'Optional' }
      } else {
        state.pathStates[key] = { state: 'ok', detail: field.optional ? 'Active' : 'Ready' }
      }
    } else {
      const reason = String(res.reason ?? 'Invalid path')
      state.pathStates[key] = {
        state: raw ? 'error' : 'missing',
        detail: raw ? reason : 'Not set',
      }
    }
  })

  state.ready = pathsReady('play', state.pathStates)
  if (state.tab === 'Play' && (wasReady !== state.ready || !state.ready)) {
    views.renderPane()
  } else if (state.tab === 'Play') {
    updateFactsBar()
    views.updateChrome()
  } else {
    if (state.tab === 'Settings' && state.settingsTab === 'advanced') drawSettingsTabContent()
    if (state.tab === 'Settings' && (state.settingsTab === 'folders' || state.search || state.changedOnly)) {
      // A blur can finish validation between mousedown and click. Leave the
      // controls mounted and refresh only the path indicators.
      for (const key of gameTabPathKeys) {
        const status = pathIndicator(key)
        const dot = el('path-dot-' + key)
        const label = el('path-state-' + key)
        if (dot) dot.className = status.dot
        if (label) {
          label.className = status.label
          label.textContent = status.detail
        }
        el('path-' + key)?.setAttribute('aria-invalid', String(status.invalid))
      }
    }
    views.updateChrome()
  }
}

function changePath(key: keyof Paths | 'mfgUnlocker', value: string): Promise<boolean> {
  if (state.updateInstalling) return Promise.resolve(false)
  if (key !== 'cacheDir') return savePath(key, value)
  // The input's change event runs on blur, before Open receives its click.
  // Keep that edit's result even if validation finishes before the click.
  const edit: CacheEdit = { value }
  state.cacheEdit = edit
  edit.saved = savePath(key, value, edit)
  return edit.saved
}

async function savePath(key: keyof Paths | 'mfgUnlocker', value: string, edit?: CacheEdit): Promise<boolean> {
  const revision = state.updateRevision
  const previous = key === 'mfgUnlocker' ? state.config.launch.mfgUnlocker : state.config.paths[key]
  const original = el<HTMLInputElement>('path-' + key)
  const syncInput = (next: string) => {
    const input = edit ? el<HTMLInputElement>('path-cacheDir') : original
    if (input) input.value = input.title = next
  }
  const pending = edit && state.cacheWrite
  if (edit && pending) {
    try {
      await pending.done
    } catch {
      if (edit !== state.cacheEdit || revision !== state.updateRevision) return false
      if (value === pending.value) {
        syncInput(edit.value = state.config.paths.cacheDir)
        return false
      }
    }
    if (edit !== state.cacheEdit || revision !== state.updateRevision) return false
  }
  if (value === (edit ? state.config.paths.cacheDir : previous)) {
    if (edit) {
      syncInput(value)
      await refreshReady()
      return edit === state.cacheEdit && revision === state.updateRevision && state.pathStates.cacheDir.state === 'ok'
    }
    return true
  }
  let saved = false
  try {
    await invoke<void>('check_path', { key, path: value })
    if (revision === state.updateRevision && (key === 'dataDir' || key === 'bindings' || key === 'gameDir')) {
      await flushPendingWrites()
    }
    if (edit && edit !== state.cacheEdit) return false
    if (revision !== state.updateRevision) {
      syncInput(key === 'mfgUnlocker' ? state.config.launch.mfgUnlocker : state.config.paths[key])
      return false
    }
    // Without a chosen file, the bindings file follows the game and data folders.
    const reloadBindings = key === 'bindings' || key === 'gameDir' ||
      (key === 'dataDir' && state.config.paths.bindings !== state.bindingsSource?.path)
    if (reloadBindings) {
      state.bindingsRevision++
      state.bindingsState = undefined
      state.bindingsSource = undefined
      state.bindingsLoading = false
      state.capturingBind = null
    }
    if (key === 'mfgUnlocker') state.config.launch.mfgUnlocker = value
    else if (!edit && key !== 'larpExe') state.config.paths[key] = value
    if (key === 'dataDir') {
      state.saveSourcesRequest++
      state.saveSources = null
      if (state.tab === 'Saves') {
        views.renderPane()
        void refreshSaveSources()
      }
    }
    syncInput(value)
    setNotice()
    const label = key === 'mfgUnlocker' ? t('Custom MFG DLL') : pathFields.find(f => f.key === key)?.label
    if (edit) {
      const done = saveConfig(label, { key: 'cacheDir', value })
      state.cacheWrite = { value, done }
      try {
        await done
      } finally {
        state.cacheWrite = undefined
        if (!state.cacheEdit) syncInput(state.config.paths.cacheDir)
      }
    } else if (key === 'larpExe') {
      await saveConfig(label, { key, value })
    } else await saveConfig(label)
    saved = true
    if (edit && (edit !== state.cacheEdit || revision !== state.updateRevision)) return false

    if (key === 'dataDir') {
      state.settingsRequest++
      state.values = {}
      await refreshSettings()
      if (previous) {
        setNotice(t('Data folder changed. Existing saves in "{0}" were not moved — use PC Setup → Import Saves if you want to copy them here.', previous))
      }
    }
    if (reloadBindings) await refreshBindings()
    if (key === 'larpExe') {
      state.packages = []
      state.runtimesChecked = false
      state.runtimeRequest++
      void refreshRuntimes(state.tab === 'System')
    }
    if (state.tab === 'Settings' && !edit) drawSettingsTabContent()
    await refreshReady()
    return !edit || state.pathStates.cacheDir.state === 'ok'
  } catch (error) {
    if (edit && (edit !== state.cacheEdit || revision !== state.updateRevision)) return false
    if (edit && !saved) syncInput(edit.value = state.config.paths.cacheDir)
    else if (!edit && (key === 'mfgUnlocker' ? state.config.launch.mfgUnlocker : state.config.paths[key]) === previous) syncInput(previous)
    setNotice(error, true)
    return false
  }
}

async function pickPath(key: keyof Paths | 'mfgUnlocker'): Promise<void> {
  if (state.updateInstalling) return
  const revision = state.updateRevision
  const before = key === 'cacheDir' ? state.cacheEdit : undefined
  const field = pathFields.find(f => f.key === key)
  const ext = key === 'mfgUnlocker' ? 'dll' : field?.ext
  const current = key === 'mfgUnlocker' ? state.config.launch.mfgUnlocker : state.config.paths[key]
  const chosen = await open({
    title: t('Select {0}', t(field?.label ?? 'MFG-Unlocker DLL')),
    directory: !ext,
    multiple: false,
    defaultPath: current || undefined,
    filters: ext ? [{ name: t('{0} files', ext.toUpperCase()), extensions: [ext] }] : undefined,
  })
  if (key === 'cacheDir' && state.cacheEdit !== before) return
  if (revision === state.updateRevision && typeof chosen === 'string') await changePath(key, chosen)
}

export { changePath, pickPath, refreshReady }
