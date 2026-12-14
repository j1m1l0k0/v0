import {
  advancedEngineFields,
  advancedGroup,
  advancedGroups,
  advancedOverrideFields,
  friendlyDescriptions,
  gameTabLaunchFields,
  gameTabPathKeys,
  graphicsTabFields,
  icons,
  launchFields,
  postfxFields,
  segmentedTitleControls,
  settingsTabs,
  upscalingTabFields,
  worldFields,
} from '../controls'
import { setNotice } from '../feedback'
import { LAUNCHER_LANGUAGES, t } from '../i18n'
import {
  PALETTE_PRESETS,
  detectActivePreset,
  getPreset,
  hasCustomTokenOverrides,
  resolveEffectiveTokens,
} from '../palette'
import { flushSettingWrites, saveConfig } from '../persistence'
import {
  dlssFgStackState,
  el,
  formatChoiceLabel,
  formatSliderReadout,
  getFieldDimState,
  isBusyProcess,
  isNvidiaGpu,
  isTitleModified,
  launchChoiceLabel,
  renderFieldByKey,
  renderLaunchFieldRow,
  renderPathSettingRow,
  renderTitleSettingRow,
  replaceContent,
  settingValue,
  tx,
} from '../render'
import { vendor } from '../runtimePlan'
import { renderUiScaleControl } from '../scale'
import { state } from '../state'
import { type LaunchOptions } from '../types'
import { esc } from '../ui'
import { type Page, views } from '../views'
import { persistBindings, refreshBindings, renderKeybindsTab } from './keybinds'
import { renderLauncherRows } from './settings-launcher-rows'

function renderUpscalingCallout(): string {
  const nvidia = isNvidiaGpu()
  const stack = dlssFgStackState()

  if (!nvidia) {
    return `
      <div class="callout" role="note">
        <div class="callout-body">
          <span class="callout-icon">${icons.info}</span>
          <p class="callout-text">
            ${vendor(state.hardware) === 'amd' ? tx('Use FSR on Radeon. DLSS requires an NVIDIA RTX card.') : tx('Try FSR Quality with 2× frame generation on AMD or Intel.')}
          </p>
        </div>
        <div class="callout-actions">
          <button type="button" class="btn sm primary" data-action="apply-best-preset">${tx('Apply FSR 2× Setup')}</button>
        </div>
      </div>`
  }

  const needsInstall = stack.checked && (!stack.streamlineReady || !stack.mfgReady)
  return `
    <div class="callout" role="note">
      <div class="callout-body">
        <span class="callout-icon">${icons.spark}</span>
        <p class="callout-text">
          ${t('Use DLSS frame generation for smoother motion on RTX cards.')}
        </p>
      </div>
      <div class="callout-actions">
        ${
          needsInstall
            ? `<button type="button" class="btn sm primary" data-action="install-dlss-fg">${icons.download}<span>${tx('Install DLSS FG + MFG')}</span></button>`
            : ''
        }
        <button type="button" class="btn sm ${needsInstall ? '' : 'primary'}" data-action="apply-best-preset">${tx('Apply RTX preset')}</button>
      </div>
    </div>`
}

function renderDlssRuntimeCallouts(): string {
  if (!state.runtimesChecked) return ''
  const dlssAvailable = !getFieldDimState('dlssInt8').disabled
  const fg = settingValue('frame_generation')
  const fgActive = fg !== 'default' && fg !== 'off'
  const wantsXess = settingValue('upscaler') === 'xess' || (fgActive && settingValue('frame_generator') === 'xess')
  const features = [
    { enabled: wantsXess, id: 'xess', label: 'Intel XeSS 3.0.2' },
    { enabled: dlssAvailable && settingValue('ray_reconstruction') === 'on', id: 'dlss-rr', label: t('DLSS Ray Reconstruction') },
    { enabled: dlssAvailable && state.config.launch.dlssInt8 !== 'off', id: 'dlss-int8', label: t('DLSS INT8 Accelerator') },
  ]
  const unavailable = !state.config.paths.larpExe
  const disabled = unavailable || state.runtimeBusy || isBusyProcess() || state.updateInstalling
  return features
    .filter(({ enabled, id }) => enabled && state.packages.some(pkg => pkg.id === id && pkg.status === 'Missing'))
    .map(({ id, label }) => `
      <div class="callout" role="note">
        <div class="callout-body">
          <span class="callout-icon">${icons.info}</span>
          <p class="callout-text">${tx('Install {0} to use this option.', label)}</p>
        </div>
        <div class="callout-actions">
          <button type="button" class="btn sm primary" data-runtime="${esc(id)}" data-unavailable="${unavailable}"${disabled ? ' disabled' : ''}>
            ${icons.download}<span>${tx('Install {0}', label)}</span>
          </button>
        </div>
      </div>`)
    .join('')
}

// A binding save can enqueue a config save when it creates bindings.ini.
// Include edits made while waiting, and stop launch/update if a write fails.
async function flushPendingWrites(): Promise<void> {
  const previousFailure = state.lastSaveFailure
  while (true) {
    if (state.colorSaveTimer !== undefined) {
      window.clearTimeout(state.colorSaveTimer)
      state.colorSaveTimer = undefined
      void saveConfig().catch(() => undefined)
    }
    if (state.bindingsSaveTimer !== undefined) void persistBindings()
    void flushSettingWrites()
    const pending = [state.configQueue, state.settingsQueue, state.bindingsQueue]
    await Promise.all(pending)
    if (pending[0] === state.configQueue && pending[1] === state.settingsQueue && pending[2] === state.bindingsQueue &&
        state.colorSaveTimer === undefined && state.bindingsSaveTimer === undefined && state.settingFlushTimer === undefined) break
  }
  if (state.lastSaveFailure && state.lastSaveFailure !== previousFailure) throw state.lastSaveFailure.error
}

function renderAppearanceSection(): string {
  const active = detectActivePreset(state.config.theme)
  const custom = hasCustomTokenOverrides(state.config.theme)
  const preset = getPreset(active)
  const resolved = resolveEffectiveTokens(state.config.theme)
  const chips = PALETTE_PRESETS.map(p => {
    const pressed = p.id === active && !custom
    return `<button type="button" class="theme-chip" data-preset="${p.id}" aria-pressed="${pressed}" title="${tx(p.tagline)}">
      <span class="theme-chip-dots" aria-hidden="true">
        <span style="background:${p.tokens.bg}"></span>
        <span style="background:${p.tokens.surface}"></span>
        <span style="background:${p.tokens.accent}"></span>
      </span>
      <span>${tx(p.name)}</span>
    </button>`
  }).join('')

  const currentLang = state.config.language
  const langSelectHtml = `
    <div class="select-wrap">
      <select id="launcher-language" class="select-native" data-launcher-language="1">
        ${LAUNCHER_LANGUAGES.map(([code, label]) => `<option value="${esc(code)}"${currentLang === code ? ' selected' : ''}>${esc(code === 'auto' ? t(label) : label)}</option>`).join('')}
      </select>
      <span class="select-chevron">${icons.chevron}</span>
    </div>`

  return `
    <div class="adv-section">
      <h3 class="adv-section-title">${esc(t('Appearance & Language'))}</h3>
      <div class="flat-rows">
        <div class="setting-row">
          <div class="setting-info">
            <div class="setting-label-row">
              <label class="setting-label" for="launcher-language">${esc(t('Launcher Language'))}</label>
            </div>
            <p class="setting-desc">${esc(t('System Default follows Windows.'))}</p>
          </div>
          <div class="setting-control-cell wide">${langSelectHtml}</div>
        </div>
        <div class="setting-row">
          <div class="setting-info">
            <div class="setting-label-row">
              <span class="setting-label">${esc(t('Interface size'))}</span>
            </div>
            <p class="setting-desc">${esc(t('Auto scales text and controls to fit the window.'))}</p>
          </div>
          <div class="setting-control-cell">${renderUiScaleControl()}</div>
        </div>
        <div class="setting-row">
          <div class="setting-info">
            <div class="setting-label-row">
              <span class="setting-label">${esc(t('Color Theme'))}</span>
            </div>
            <p class="setting-desc">${esc(t('Changes colors in the launcher and game overlays.'))}</p>
          </div>
          <div class="setting-control-cell">
            <div class="theme-presets-inline" role="group" aria-label="${tx('Color Theme')}">${chips}</div>
          </div>
        </div>
        <div class="setting-row">
          <div class="setting-info">
            <div class="setting-label-row">
              <span class="setting-label">${esc(t('Palette Studio'))}</span>
            </div>
            <p class="setting-desc">${esc(t('Customize individual colors.'))}</p>
          </div>
          <div class="setting-control-cell">
            <button type="button" class="palette-trigger" id="palette-trigger"
              data-action="open-palette" aria-haspopup="dialog" aria-expanded="${state.paletteOpen}" aria-controls="palette-drawer">
              <span class="swatch-trio" id="palette-trigger-swatches" aria-hidden="true">
                ${[resolved.bg, resolved.surface, resolved.accent].map(c => `<span class="swatch-dot" style="background:${c}"></span>`).join('')}
              </span>
              <span id="palette-trigger-name">${esc(custom ? t('{0} (Custom)', t(preset.name)) : t(preset.name))}</span>
            </button>
          </div>
        </div>
      </div>
    </div>`
}

function drawSettingsTabContent(): void {
  const host = el('settings-content')
  if (!host) return

  // Update underline tabs active state
  for (const btn of document.querySelectorAll<HTMLButtonElement>('[data-settings-tab]')) {
    const active = btn.dataset.settingsTab === state.settingsTab
    btn.setAttribute('aria-selected', String(active))
    btn.tabIndex = active ? 0 : -1
    if (active) host.setAttribute('aria-labelledby', btn.id)
  }

  // Update Reset Tab button label/visibility
  const resetBtn = el<HTMLButtonElement>('reset-tab-btn')
  if (resetBtn) {
    resetBtn.hidden = state.settingsTab === 'game'
    resetBtn.disabled = state.settingsTab === 'keybinds' && (!state.bindingsSource || state.bindingsLoading)
  }

  if (state.settingsTab === 'graphics') {
    replaceContent(host, `
      <div class="flat-rows">${graphicsTabFields.map(renderFieldByKey).join('')}</div>
      <div class="adv-section">
        <h3 class="adv-section-title">${esc(t('Post-Processing & Screen Effects'))}</h3>
        <div class="flat-rows">${postfxFields.map(renderFieldByKey).join('')}</div>
      </div>
      <div class="adv-section">
        <h3 class="adv-section-title">${esc(t('World & Performance'))}</h3>
        <div class="flat-rows">${worldFields.map(renderFieldByKey).join('')}</div>
      </div>`)
    return
  }

  if (state.settingsTab === 'upscaling') {
    replaceContent(host, `
      ${renderUpscalingCallout()}
      ${renderDlssRuntimeCallouts()}
      <div class="flat-rows">${upscalingTabFields.map(renderFieldByKey).join('')}</div>`)
    return
  }

  if (state.settingsTab === 'keybinds') {
    if (!state.bindingsState && !state.bindingsLoading && !state.bindingsError) {
      void refreshBindings()
    }
    replaceContent(host, renderKeybindsTab())
    return
  }

  if (state.settingsTab === 'game') {
    replaceContent(host, `
      ${renderAppearanceSection()}
      <div class="flat-rows">
        <div class="setting-row">
          <div class="setting-info">
            <span class="setting-label">${tx('VODKA version')}</span>
            <p class="setting-desc"><bdi dir="ltr">v${esc(state.boot.appVersion)}</bdi></p>
          </div>
          <div class="setting-control-cell">
            <button type="button" class="btn sm" data-action="previous-versions">
              ${icons.revert}<span>${tx('Previous versions')}</span>
            </button>
          </div>
        </div>
        ${renderLauncherRows()}
        ${gameTabLaunchFields.map(renderFieldByKey).join('')}
      </div>
      <div class="adv-section">
        <h3 class="adv-section-title">${esc(t('Paths & Driver Profile'))}</h3>
        <div class="flat-rows">
          ${gameTabPathKeys.map(renderPathSettingRow).join('')}
          <div class="setting-row">
            <div class="setting-info">
              <span class="setting-label">${tx('Coming from LarpCity?')}</span>
              <p class="setting-desc">${tx('Bring your story saves over. Your current VODKA saves are backed up first, never deleted.')}</p>
            </div>
            <div class="setting-control-cell">
              <button type="button" class="btn sm" data-action="show-saves">
                ${icons.folder}<span>${tx('Import saves')}</span>
              </button>
            </div>
          </div>
          ${isNvidiaGpu() ? `<div class="setting-row">
            <div class="setting-info">
              <div class="setting-label-row">
                <span class="setting-label">${tx('NVIDIA Driver Shader Profile')}</span>
              </div>
              <p class="setting-desc">${tx('Changes NVIDIA driver settings. May ask for administrator approval.')}</p>
            </div>
            <div class="setting-control-cell">
              <button type="button" class="btn sm" data-process="profile">${icons.spark}<span>${tx('Apply NV Profile')}</span></button>
            </div>
          </div>` : ''}
        </div>
      </div>`)
    views.updateChrome()
    return
  }

  // Advanced tab: search bar + Engine Tuning + Overrides + Untested 65 engine fields
  const words = state.search.toLowerCase().trim().split(/\s+/).filter(Boolean)
  const matches = (...parts: string[]): boolean => {
    if (!words.length) return true
    const hay = parts.map(part => `${part} ${t(part)}`).join(' ').toLowerCase()
    return words.every(w => hay.includes(w))
  }

  const filterKeys = (keys: string[], groupLabel: string, searchAliases: string): string =>
    keys
      .map(key => {
        const def = state.definitions.get(key)
        if (def && matches(groupLabel, searchAliases, key, def.label, def.description, friendlyDescriptions[key] ?? '', ...(segmentedTitleControls[key] ?? []).map(item => item.label), ...def.choices, ...def.choices.map(formatChoiceLabel))) {
          return renderTitleSettingRow(def)
        }
        const lf = launchFields.find(f => f.key === key)
        const choices = lf?.choices?.map(c => c[1]) ?? []
        if (lf && matches(groupLabel, searchAliases, key, lf.label, lf.description, ...choices)) {
          return renderLaunchFieldRow(lf)
        }
        return ''
      })
      .join('')

  const engineHtml = filterKeys(advancedEngineFields, 'Engine & Performance Tuning', 'engine performance tuning')
  const overridesHtml =
    filterKeys(advancedOverrideFields, 'Overrides & Entitlements', 'overrides entitlements mfg unlocker') +
    (matches('shader replacements folder override', 'shaderReplace', t('Shader Replacements Folder')) ? renderPathSettingRow('shaderReplace') : '')

  const advancedDefs = [...state.definitions.values()].filter(def => def.advanced)
  let untestedCount = 0
  const untestedGroupsHtml = advancedGroups
    .map(group => {
      const defs = advancedDefs.filter(
        def =>
          advancedGroup(def) === group &&
          matches('Untested Title Graphics', 'untested engine graphics', group, def.key, def.label, def.description, ...def.choices, ...def.choices.map(formatChoiceLabel)),
      )
      if (!defs.length) return ''
      untestedCount += defs.length
      return `<div class="adv-group-title">${tx(group)} · ${defs.length}</div>
        <div class="flat-rows inset">${defs.map(renderTitleSettingRow).join('')}</div>`
    })
    .join('')

  let sections = ''
  if (engineHtml) {
    sections += `
      <div class="adv-section">
        <h3 class="adv-section-title">${tx('DLSS and performance')}</h3>
        <div class="flat-rows">${engineHtml}</div>
      </div>`
  }
  if (overridesHtml) {
    sections += `
      <div class="adv-section">
        <h3 class="adv-section-title">${tx('Overrides & Entitlements')}</h3>
        <div class="flat-rows">${overridesHtml}</div>
      </div>`
  }
  if (untestedGroupsHtml) {
    const isOpen = words.length > 0 || state.untestedOpen
    sections += `
      <details class="card adv-disclosure" id="advanced-disclosure"${isOpen ? ' open' : ''}>
        <summary>
          <span class="card-head-left">
            <span class="card-title">${tx('Experimental graphics')}</span>
            <span class="card-subtitle">${tx('{0} raw engine settings · host effect untested', untestedCount)}</span>
          </span>
          <span class="chevron">${icons.chevron}</span>
        </summary>
        ${untestedGroupsHtml}
      </details>`
  }

  // Filtering must not replace the active input (including during IME composition).
  const results = sections || `<div class="empty-state">${tx('No advanced settings match “{0}”.', state.search.trim())}</div>`
  const existing = el('advanced-results')
  if (existing) {
    replaceContent(existing, results)
    const clear = el('search-clear')
    if (clear) clear.hidden = !state.search
    return
  }
  host.innerHTML = `
    <div class="adv-search-row">
      <div class="search-wrap">
        <span class="search-icon">${icons.search}</span>
        <input type="text" class="input" id="setting-search" value="${esc(state.search)}"
          placeholder="${tx('Filter advanced & engine settings…')}" autocomplete="off" spellcheck="false" aria-label="${tx('Filter advanced settings')}">
        <button type="button" class="search-clear" id="search-clear" data-action="clear-search" aria-label="${tx('Clear search')}"${state.search ? '' : ' hidden'}>${icons.close}</button>
      </div>
      <button type="button" class="btn sm ghost" data-action="reload-settings" title="${tx('Reload settings.ini from disk')}">
        ${icons.refresh}<span>${tx('Reload INI')}</span>
      </button>
    </div>
    <div id="advanced-results" class="settings-content">${results}</div>`
}

function renderSettings(): string {
  return `
    <div class="settings-shell">
      <div class="tabs-row">
        <div class="underline-tabs" role="tablist" aria-label="${tx('Settings categories')}">
          ${settingsTabs
            .map(
              item => `<button type="button" class="underline-tab" role="tab" id="category-${item.id}" aria-controls="settings-content" data-settings-tab="${item.id}" aria-selected="${state.settingsTab === item.id}">${esc(t(item.label))}</button>`,
            )
            .join('')}
        </div>
        <div class="settings-header-right">
          <span class="sync-pill" id="settings-sync-pill" role="status"><span class="dot ok"></span><span>${esc(t('Auto-saved'))}</span></span>
          <button type="button" class="link-btn quiet" id="reset-tab-btn" data-action="reset-tab">
            ${icons.revert}<span>${esc(t('Reset tab'))}</span>
          </button>
        </div>
      </div>
      <div class="settings-content" id="settings-content" role="tabpanel"></div>
    </div>`
}

function syncSliderInPlace(key: string): void {
  const current = settingValue(key)
  const slider = document.querySelector<HTMLInputElement>(`input[data-slider="${CSS.escape(key)}"]`)
  if (!slider) return
  const sl = formatSliderReadout(key, current)
  slider.value = String(sl.index)
  slider.setAttribute('aria-valuetext', sl.text)
  slider.style.setProperty('--fill', `${sl.pct}%`)
  slider.classList.toggle('is-default', sl.isDefault)
  const readout = el('slider-readout-' + key)
  if (readout) {
    readout.textContent = sl.text
    readout.classList.toggle('is-default', sl.isDefault)
  }
  const row = slider.closest<HTMLElement>('.setting-row')
  if (row) row.classList.toggle('is-modified', isTitleModified(key))
}

function refreshSettingsViewPreservingFocus(): void {
  if (state.tab === 'Play') {
    views.updateQuickGraphics()
    return
  }
  if (state.tab !== 'Settings') return
  drawSettingsTabContent()
}

function setLaunchOptionValue(key: keyof LaunchOptions, value: string | boolean | number | null): void {
  Object.assign(state.config.launch, { [key]: value })
  const field = launchFields.find(f => f.key === key)
  const label = key === 'resolution' ? t('Resolution') : t(field?.label ?? key)
  const choice = field?.choices?.find(([id]) => id === String(value))
  const valStr = choice ? launchChoiceLabel(choice[1])
    : typeof value === 'boolean' ? (value ? t('On') : t('Off'))
    : value == null ? t('Default') : formatChoiceLabel(String(value))
  void saveConfig(`${label}: ${valStr}`).catch(() => undefined)
  refreshSettingsViewPreservingFocus()
}

function handleLaunchInput(target: HTMLInputElement | HTMLSelectElement, key: keyof LaunchOptions): void {
  if (!target.reportValidity()) return
  const field = launchFields.find(f => f.key === key)
  let value: string | boolean | number | null = target.value
  if (target instanceof HTMLInputElement) {
    if (target.type === 'checkbox') value = target.checked
    else if (target.type === 'number') value = target.value === '' ? null : target.valueAsNumber
  } else if (key === 'subrenderWorkers') {
    value = Number(target.value)
  }
  if (
    typeof value === 'number' &&
    (!Number.isFinite(value) || (field?.control === 'integer' && !Number.isSafeInteger(value)))
  ) {
    setNotice(t('Enter a valid number for {0}.', t(field?.label ?? key)), true)
    return
  }
  setLaunchOptionValue(key, value)
}

function applyBestPreset(): void {
  const nvidia = isNvidiaGpu()
  if (nvidia) {
    state.config.launch.useMfgUnlocker = true
    void saveConfig(t('MFG-Unlocker: On')).catch(() => undefined)
    state.pendingSettingWrites.upscaler = 'dlss'
    state.pendingSettingWrites.upscaler_mode = 'quality'
    state.pendingSettingWrites.frame_generation = '2x'
    state.pendingSettingWrites.frame_generator = 'dlss'
    state.pendingSettingWrites.reflex = 'on'
    state.values.upscaler = 'dlss'
    state.values.upscaler_mode = 'quality'
    state.values.frame_generation = '2x'
    state.values.frame_generator = 'dlss'
    state.values.reflex = 'on'
    void flushSettingWrites(t('DLSS Quality + DLSS FG 2× + Reflex'))
  } else {
    state.pendingSettingWrites.upscaler = 'fsr'
    state.pendingSettingWrites.upscaler_mode = 'quality'
    state.pendingSettingWrites.frame_generation = '2x'
    state.pendingSettingWrites.frame_generator = 'fsr'
    state.values.upscaler = 'fsr'
    state.values.upscaler_mode = 'quality'
    state.values.frame_generation = '2x'
    state.values.frame_generator = 'fsr'
    void flushSettingWrites(t('FSR Quality + FSR FG 2×'))
  }
  refreshSettingsViewPreservingFocus()
}

async function resetActiveSettingsTab(): Promise<void> {
  if (state.settingsTab === 'keybinds') {
    state.capturingBind = null
    await persistBindings(t('Keybinds reset'), true)
    return
  }

  const resetKeys = (keys: string[]) => {
    let launchChanged = false
    for (const key of keys) {
      if (key === 'resolution') {
        state.config.launch.resolution = state.boot.defaultLaunch.resolution
        launchChanged = true
        continue
      }
      const def = state.definitions.get(key)
      if (def && !def.launchOnly) {
        delete state.values[key]
        state.pendingSettingWrites[key] = 'default'
      } else if (key in state.boot.defaultLaunch) {
        Object.assign(state.config.launch, { [key]: state.boot.defaultLaunch[key as keyof LaunchOptions] })
        launchChanged = true
      }
    }
    return launchChanged
  }

  let launchChanged = false
  let tabLabel = ''
  if (state.settingsTab === 'graphics') {
    tabLabel = 'Graphics'
    launchChanged = resetKeys([...graphicsTabFields, ...postfxFields, ...worldFields])
  } else if (state.settingsTab === 'upscaling') {
    tabLabel = 'Upscaling & Frame Gen'
    launchChanged = resetKeys(upscalingTabFields)
  } else if (state.settingsTab === 'advanced') {
    tabLabel = 'Advanced'
    const allAdv = [
      ...advancedEngineFields,
      ...advancedOverrideFields,
      ...[...state.definitions.values()].filter(d => d.advanced).map(d => d.key),
    ]
    launchChanged = resetKeys(allAdv)
  }

  drawSettingsTabContent()
  if (launchChanged) await saveConfig(t('{0} reset', t(tabLabel)))
  await flushSettingWrites(t('{0} reset', t(tabLabel)))
}

const settingsPage: Page = {
  render: renderSettings, mounted: drawSettingsTabContent,
}

export {
  applyBestPreset,
  drawSettingsTabContent,
  flushPendingWrites,
  handleLaunchInput,
  refreshSettingsViewPreservingFocus,
  resetActiveSettingsTab,
  setLaunchOptionValue,
  settingsPage,
  syncSliderInPlace,
}
