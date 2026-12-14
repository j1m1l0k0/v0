import { backendText } from './backend-text'
import { icons, pathFields, pathsReady } from './controls'
import { t } from './i18n'
import { updateShaderDrawer } from './pages/play'
import { playWhenDone, shadersReady } from './preparation'
import { el, formatDuration, isBusyProcess, tx } from './render'
import { state } from './state'
import { esc } from './ui'

function actionbar(): string {
  return `<footer class="actionbar">
    <button type="button" class="foot-status" id="foot-status" data-action="rail-status" title="${tx('Show details')}" hidden>
      <span class="dot" id="rail-status-dot"></span>
      <span class="rail-status-text" id="rail-status-text"></span>
    </button>
    <div class="shader-progress" id="shader-progress" hidden>
      <div><span id="shader-pct" class="shader-pct">…</span><span id="shader-eta"></span></div>
      <div class="progress-track indeterminate" id="shader-track" role="progressbar" aria-label="${tx('Shader preparation progress')}">
        <div class="progress-fill" id="shader-fill"></div>
      </div>
    </div>
    <label id="play-after-label" hidden>
      <input type="checkbox" id="play-after">${tx('Play when done')}
    </label>
    <div class="launch-group">
      <button type="button" class="btn primary btn-launch" id="topbar-launch" data-action="topbar-launch" disabled>
        ${icons.play}<span>${tx('Play')}</span>
      </button>
      <button type="button" class="btn primary" id="launch-more" popovertarget="launch-menu" aria-label="${tx('More launch options')}" title="${tx('More launch options')}">${icons.chevron}</button>
      <div class="action-menu" popover id="launch-menu" role="group" aria-label="${tx('More launch options')}">
        <button type="button" data-process="play">${icons.play}<span id="launch-now">${tx('Play now (may stutter)')}</span></button>
        <button type="button" data-action="prepare-play" id="prepare-play">${icons.shaders}${tx('Prepare & play')}</button>
        <button type="button" data-process="shaders">${icons.shaders}${tx('Prepare shaders only')}</button>
        <button type="button" data-jump-settings="game">${icons.settings}${tx('Launch options')}</button>
        <button type="button" data-tab="Mods">${icons.mods}${tx('Mods')}</button>
      </div>
    </div>
  </footer>`
}

function statusText(): string {
  if (state.stopping) return t('Stopping…')
  if (state.process?.active) {
    if (state.process.kind === 'profile') return t('NV Profile…')
    if (state.process.kind === 'shaders') return ''
    const start = state.telemetry.startedAt
    return t('Running · {0}', start ? formatDuration(Date.now() - start) : '00:00')
  }
  if (state.starting) return t('Starting…')
  if (state.runtimeBusy) return state.runtimeProgress?.message
    ? t('Installing · {0}', backendText(state.runtimeProgress.message)) : t('Installing runtimes…')
  if (!state.ready) {
    const missing = pathFields.filter(field => !field.optional && state.pathStates[field.key].state !== 'ok')
    return t('Missing: {0}', missing.map(field => t(field.shortLabel)).join(', '))
  }
  return ''
}

function updateTopbarLiveChip(): void {
  const status = el('foot-status')
  if (!status) return
  const text = statusText()
  status.hidden = !text
  el('rail-status-text')!.textContent = text
  el('rail-status-dot')!.className = state.stopping || (!state.ready && !isBusyProcess()) ? 'dot warn' : 'dot live'
}

function updateActionbar(): void {
  const main = el<HTMLButtonElement>('topbar-launch')
  if (!main) return
  const active = !!state.process?.active
  const playing = active && state.process?.kind === 'play'
  const preparing = active && state.process?.kind === 'shaders'
  const blocked = state.stopping || state.starting || state.runtimeBusy || state.updateInstalling || !!state.setupBusy
  const label = active
    ? state.stopping ? (playing ? t('Stopping…') : t('Canceling…')) : playing ? t('Stop game') : t('Cancel')
    : state.starting ? t('Starting…') : t('Play')
  main.innerHTML = `${active ? icons.stop : icons.play}<span>${esc(label)}</span>`
  main.classList.toggle('is-running', active)
  main.disabled = state.stopping || state.starting || (!active && (blocked || !state.ready))
  main.title = !active && !state.ready ? t('Finish setup on the Play page first') : ''

  const more = el<HTMLButtonElement>('launch-more')!
  more.hidden = active
  more.disabled = blocked
  if (active) el('launch-menu')?.hidePopover()
  const now = el('launch-now')
  if (now) now.textContent = shadersReady() ? t('Play') : t('Play now (may stutter)')
  el<HTMLButtonElement>('prepare-play')!.disabled = blocked || active || !state.ready || !pathsReady('shaders', state.pathStates)
  el('shader-progress')!.hidden = !preparing
  el('play-after-label')!.hidden = !preparing
  const after = el<HTMLInputElement>('play-after')!
  after.checked = playWhenDone()
  after.disabled = !state.ready || state.stopping
  updateTopbarLiveChip()
  if (preparing) updateShaderDrawer()
}

export { actionbar, updateActionbar, updateTopbarLiveChip }
