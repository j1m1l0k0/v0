import { icons } from './controls'
import { t } from './i18n'
import { formatChoiceLabel, isBusyProcess, tx } from './render'
import { state } from './state'
import type { LinuxOptions } from './types'
import { esc } from './ui'

export const runnerLabels = {
  proton: 'Proton folder',
  wine: 'Wine executable',
  protonPrefix: 'Proton prefix',
  winePrefix: 'Wine prefix',
  fsr: 'FSR runtime folder',
}
export type RunnerPath = keyof typeof runnerLabels
export const pinKeys = ['frame_rate', 'display_mode', 'upscaler', 'upscaler_mode', 'frame_generation'] as const
export type Pin = typeof pinKeys[number]

export function runnerBlocked(): boolean {
  return !!state.setupBusy || isBusyProcess() || state.runtimeBusy || state.updateInstalling
}

function selectField(id: string, label: string, value: string, choices: string[]): string {
  return `<div class="setting-row" data-row-key="runner-${id}">
    <div class="setting-info"><label class="setting-label" for="runner-${id}">${tx(label)}</label></div>
    <div class="setting-control-cell"><div class="select-wrap">
      <select id="runner-${id}" class="select-native" data-runner-field="${id}"${runnerBlocked() ? ' disabled' : ''}>
        ${choices.map(option => `<option value="${esc(option)}"${option === value ? ' selected' : ''}>${esc(
          option === 'proton' ? 'Proton (umu)' : option === 'wine' ? 'Wine' : option ? formatChoiceLabel(option) : t('Inherit')
        )}</option>`).join('')}
      </select><span class="select-chevron">${icons.chevron}</span>
    </div></div>
  </div>`
}

export function renderPins(): string {
  const options = state.config.linux
  if (!options) return ''
  return `<details class="runner-pins"><summary>${tx('Launch overrides')}</summary>
    <p class="setting-desc">${tx('Overrides lock the corresponding F10 controls. Choose Inherit to use the environment or game settings.')}</p>
    ${pinKeys.map(id => {
      const def = state.definitions.get(id)
      return def ? selectField(id, def.label, options.pins[id] ?? '', ['', ...def.choices]) : ''
    }).join('')}
  </details>`
}

function runnerPath(key: RunnerPath, options: LinuxOptions): string {
  const value = options[key]
  const hints = state.boot.platform.prefixes
  const initial = state.boot.config.linux
  const hint = (key === 'protonPrefix' && !initial?.protonPrefix && hints?.[0]) ||
    (key === 'winePrefix' && !initial?.winePrefix && hints?.[1]) || t('Auto')
  const disabled = runnerBlocked() ? ' disabled' : ''
  return `<div class="setting-row is-path-row">
    <label class="setting-label" for="runner-${key}">${tx(runnerLabels[key])}</label>
    <div class="path-input-group">
      <input id="runner-${key}" class="input" dir="ltr" spellcheck="false" data-runner-field="${key}"
        value="${esc(value)}" placeholder="${esc(hint)}" title="${esc(value || hint)}"${disabled}>
      <button type="button" class="btn sm" data-runner-action="${key}"${disabled}>${icons.folder}${tx('Browse')}</button>
    </div>
  </div>`
}

export type RunnerReport = { details: string; error: boolean; config: string }
export const setupReport: { current?: RunnerReport } = {}
export function renderRunnerSetup(): string {
  const options = state.config.linux
  const report = setupReport.current
  const facts = state.boot.platform
  if (!options || !facts.runnerChoices.length) return ''
  const disabled = runnerBlocked() ? ' disabled' : ''
  const paths: RunnerPath[] = [options.runner, options.runner === 'wine' ? 'winePrefix' : 'protonPrefix', 'fsr']
  return `<section class="runner-setup" aria-label="${tx('Linux setup')}">
    ${selectField('runner', 'Runner', options.runner, facts.runnerChoices)}
    <details id="runner-paths"${options.runner === 'wine' ? ' open' : ''}>
      <summary>${tx('Runner paths')}</summary>
      ${paths.map(key => runnerPath(key, options)).join('')}
    </details>
    <p class="runtime-detail">${tx('Check files and paths without starting the game or downloading anything.')}</p>
    <div class="runtime-actions">
      ${facts.actions.includes('checkSetup') ? `<button type="button" class="btn sm" data-runner-action="check"${disabled}>${tx('Check setup')}</button>` : ''}
      ${facts.actions.includes('installCompiler') ? `<button type="button" class="btn sm ghost" data-runner-action="compiler"${disabled}>${tx('Install shader compiler…')}</button>` : ''}
    </div>
    ${state.setupBusy === 'runner-check' ? `<p role="status">${tx('Checking…')}</p>` : ''}
    ${report && report.config === JSON.stringify(state.config) ? `<p class="runtime-detail" role="${report.error ? 'alert' : 'status'}">${esc(report.details)}</p>` : ''}
  </section>`
}
