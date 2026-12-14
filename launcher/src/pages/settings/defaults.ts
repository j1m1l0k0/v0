import { flashSaved } from '../../feedback'
import { t } from '../../i18n'
import { applyThemeToDocument, buildThemeForPreset, detectActivePreset, hasCustomTokenOverrides } from '../../palette'
import { flushSettingWrites, saveConfig } from '../../persistence'
import { isFieldModified, tx } from '../../render'
import { applyUiScale, readUiScale, writeUiScale } from '../../scale'
import { state } from '../../state'
import { views } from '../../views'
import { persistBindings } from '../keybinds'
import { bindingChanged, resetBinding } from './bindings'
import { settingsSections, type Section } from './sections'

export function changedSettings(sections: Section[]): Set<string> {
  const changed = new Set<string>()
  for (const section of sections) {
    for (const key of section.keys) {
      if (section.id === 'keybinds') {
        if (state.bindingsState && bindingChanged(state.bindingsState, key)) changed.add(key)
      } else if (key === 'theme') {
        if (detectActivePreset(state.config.theme) !== 'ember' || hasCustomTokenOverrides(state.config.theme)) changed.add(key)
      } else if (key === 'language') {
        if (state.config.language !== 'auto') changed.add(key)
      } else if (key === 'uiScale') {
        if (readUiScale() !== 'auto') changed.add(key)
      } else if (key === 'rememberWindowState') {
        if (state.config.rememberWindowState === false) changed.add(key)
      } else if (key === 'bindings' || key === 'shaderReplace') {
        // Required install paths have no factory value. Optional overrides do.
        if (state.config.paths[key]) changed.add(key)
      } else if ((state.definitions.has(key) || Object.hasOwn(state.boot.defaultLaunch, key)) && isFieldModified(key)) {
        changed.add(key)
      }
    }
  }
  return changed
}

type ResetHooks = {
  changeLanguage: (value: string) => Promise<void>
  changePath: (key: 'bindings' | 'shaderReplace', value: string) => Promise<boolean>
}

function confirmSection(label: string): Promise<boolean> {
  const dialog = document.createElement('dialog')
  dialog.className = 'version-picker reset-section-dialog'
  dialog.setAttribute('aria-labelledby', 'reset-heading')
  dialog.innerHTML = `<form method="dialog">
    <h2 id="reset-heading">${tx('Reset {0} to defaults?', t(label))}</h2>
    <div class="version-actions">
      <button type="submit" value="cancel" class="btn" autofocus>${tx('Cancel')}</button>
      <button type="submit" value="reset" class="btn primary">${tx('Reset section')}</button>
    </div>
  </form>`
  document.body.append(dialog)
  return new Promise(resolve => {
    dialog.addEventListener('close', () => {
      dialog.remove()
      resolve(dialog.returnValue === 'reset')
    }, { once: true })
    dialog.showModal()
  })
}

export async function resetActiveSettingsTab(hooks: ResetHooks): Promise<void> {
  const sections = settingsSections(state.definitions.values())
  const section = sections.find(item => item.id === state.settingsTab)!
  if (state.search.trim() || state.changedOnly || !await confirmSection(section.label)) return
  if (state.updateInstalling || state.tab !== 'Settings' || state.settingsTab !== section.id) return
  if (section.id === 'keybinds') {
    state.capturingBind = null
    await persistBindings(t('Keybinds reset'), true)
    return
  }
  const changed = changedSettings(sections)
  const keys = section.keys.filter(key => changed.has(key))
  let launchChanged = false
  for (const key of keys) {
    if (Object.hasOwn(state.boot.defaultLaunch, key)) {
      Object.assign(state.config.launch, { [key]: state.boot.defaultLaunch[key as keyof typeof state.boot.defaultLaunch] })
      launchChanged = true
    } else if (state.definitions.has(key)) {
      delete state.values[key]
      state.pendingSettingWrites[key] = 'default'
    }
  }
  const label = t('{0} reset', t(section.label))
  const writes: Promise<void>[] = [flushSettingWrites(label)]
  if (launchChanged) writes.push(saveConfig(label))
  views.drawSettingsTabContent()
  await Promise.all(writes)
  for (const key of keys) {
    if (!state.definitions.has(key) && !Object.hasOwn(state.boot.defaultLaunch, key)) await resetSetting(key, hooks)
  }
}

export async function resetSetting(key: string, hooks: ResetHooks): Promise<void> {
  if (key === 'language') return hooks.changeLanguage('auto')
  if (key === 'bindings' || key === 'shaderReplace') {
    await hooks.changePath(key, '')
    return
  }
  if (key === 'rememberWindowState') {
    await saveConfig(undefined, { key, value: true })
    flashSaved(t('Saved'))
  } else if (key === 'uiScale') {
    writeUiScale('auto')
    await applyUiScale()
    flashSaved(t('Saved'))
  } else if (key === 'theme') {
    state.config.theme = buildThemeForPreset('ember')
    applyThemeToDocument(state.config.theme)
    views.renderPane()
    await saveConfig(t('Color Theme'))
  } else if (state.bindingsState) {
    resetBinding(state.bindingsState, key)
    void persistBindings(t('Keybind saved'))
  }
  views.drawSettingsTabContent()
}
