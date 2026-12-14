import { backendText } from '../backend-text'
import { icons, segmentedTitleControls } from '../controls'
import { updateFrameMetrics } from '../frameMetrics'
import { getLanguage, t } from '../i18n'
import {
  baseName,
  compactGpuName,
  displayChoice,
  dlssFgStackState,
  el,
  formatBytes,
  formatDuration,
  frameGenerationOptions,
  getFieldDimState,
  isBusyProcess,
  isIntelGpu,
  isNvidiaGpu,
  renderResolutionSelectHtml,
  renderSegmentedHtml,
  renderUpscalerModeSelectHtml,
  replaceContent,
  selectedRuntimes,
  settingValue,
  tx,
} from '../render'
import { ShaderStats } from '../shaderStats'
import { state } from '../state'
import { type LogLine, type ProcessKind } from '../types'
import { esc, renderSwitch } from '../ui'
import { type Page, views } from '../views'
import { updateCrashCard } from './crash-card'
import { renderFirstRunSetup, showFirstRun } from './first-run'

function resetLiveMetrics(kind: ProcessKind): void {
  state.telemetry = { startedAt: Date.now(), fps: null, frameMs: null }
  if (kind === 'shaders') {
    state.shaderStats = new ShaderStats()
    state.shaderResult = undefined
  }
}

function ingestLogMetrics(line: LogLine): void {
  const text = line.text
  if (state.process?.active && state.process.kind === 'play' && updateFrameMetrics(state.telemetry, text)) {
    updateHeroLiveReadout()
    views.updateTopbarLiveChip()
  }
  if (state.process?.active && state.process.kind === 'shaders' && state.shaderStats.ingest(text)) updateShaderDrawer()

}

// The Play/Stop button lives in the footer (updateChrome); the Play page only shows live stats.
function updateHeroButtons(): void {
  updateHeroLiveReadout()
}

function updateHeroLiveReadout(): void {
  const box = el('hero-telemetry')
  if (!box) return
  const show = !!state.process?.active && state.process.kind === 'play'
  box.hidden = !show
  if (!show) return

  const elapsedEl = el('telemetry-elapsed')
  const fpsEl = el('telemetry-fps')
  const msEl = el('telemetry-ms')
  if (elapsedEl) {
    elapsedEl.textContent = state.telemetry.startedAt ? formatDuration(Date.now() - state.telemetry.startedAt) : '00:00'
  }
  if (fpsEl) {
    fpsEl.innerHTML = state.telemetry.fps != null ? `${state.telemetry.fps.toFixed(1)}<small>FPS</small>` : '—'
  }
  if (msEl) {
    msEl.innerHTML = state.telemetry.frameMs != null ? `${state.telemetry.frameMs.toFixed(1)}<small>${tx('ms')}</small>` : '—'
  }
}

function updateShaderDrawer(): void {
  const result = el('shader-result')
  const summary = el('shader-result-text')
  if (result && summary) {
    result.hidden = !state.shaderResult || !!state.process?.active
    if (state.shaderResult) summary.textContent = state.shaderStats.summary(state.shaderResult.interrupted, t, getLanguage())
  }
  const drawer = el('shader-drawer')
  if (!drawer) return
  const show = !!state.process?.active && state.process.kind === 'shaders'
  drawer.hidden = !show
  const limitEl = el('shader-compile-limit')
  if (limitEl) {
    const limit = show ? state.shaderStats.compileLimit : null
    const notice = !limit ? '' : limit.reason === 'commit'
      ? t('Windows is near its commit limit. Worker limit reduced to {0}.', limit.workers)
      : t('Available RAM is low. Worker limit reduced to {0}.', limit.workers)
    limitEl.hidden = !notice
    if (limitEl.textContent !== notice) limitEl.textContent = notice
  }
  if (!show || !state.process) return

  const msgEl = el('shader-msg')
  const pctEl = el('shader-pct')
  const track = el('shader-track')
  const fill = el('shader-fill')
  const cTrans = el('shader-c-translated')
  const cCached = el('shader-c-cached')
  const cPipes = el('shader-c-pipelines')
  const cElapsed = el('shader-c-elapsed')
  const cancelBtn = el<HTMLButtonElement>('shader-cancel')

  const label = el('shader-counter-label')
  if (label) label.textContent = t(state.shaderStats.label)
  const done = state.process.done ?? state.shaderStats.done
  const total = state.process.total ?? state.shaderStats.total
  const hasDeterminate = done != null && total != null && total > 0
  const pct = hasDeterminate ? Math.min(100, Math.round((Math.min(done, total) / total) * 100)) : null

  if (msgEl) {
    if (hasDeterminate) {
      msgEl.textContent = t('Translating shaders · {0} / {1}', done.toLocaleString(getLanguage()), total.toLocaleString(getLanguage()))
    } else if (!state.process.message || /^preparing shaders$/i.test(state.process.message.trim()) || /^starting/i.test(state.process.message.trim())) {
      msgEl.textContent = t('Scanning game shader archives (~1–2 min on first pass)…')
    } else {
      msgEl.textContent = backendText(state.process.message)
    }
  }
  if (cancelBtn) cancelBtn.disabled = state.stopping

  if (pctEl) pctEl.textContent = pct != null ? `${pct}%` : '…'
  if (track && fill) {
    track.classList.toggle('indeterminate', !hasDeterminate)
    fill.style.width = pct != null ? `${pct}%` : '34%'
  }

  if (cTrans) {
    cTrans.textContent =
      done != null && total != null ? `${done.toLocaleString(getLanguage())} / ${total.toLocaleString(getLanguage())}` : done != null ? done.toLocaleString(getLanguage()) : '—'
  }
  if (cCached) cCached.textContent = state.shaderStats.cached != null ? state.shaderStats.cached.toLocaleString(getLanguage()) : '—'
  if (cPipes) cPipes.textContent = state.shaderStats.pipelines != null ? state.shaderStats.pipelines.toLocaleString(getLanguage()) : '—'
  if (cElapsed) {
    cElapsed.textContent = state.telemetry.startedAt ? formatDuration(Date.now() - state.telemetry.startedAt) : '00:00'
  }
}

function renderMfgBannerOnPlay(): string {
  if (!isNvidiaGpu()) return ''
  const stack = dlssFgStackState()
  const fgVal = settingValue('frame_generation')
  const fgActive = fgVal !== 'default' && fgVal !== 'off'
  const genVal = settingValue('frame_generator')
  const usingDlssFg = fgActive && genVal !== 'fsr' && genVal !== 'xess'

  if (!stack.checked) return ''

  if (stack.streamlineReady && stack.mfgReady) {
    const enabled = state.config.launch.useMfgUnlocker
    return `
      <div class="mfg-inline-bar">
        <div class="mfg-inline-info">
          <span class="dot ${enabled ? 'ok' : 'hollow'}"></span>
          <span>
            <strong>MFG-Unlocker v1.7.3</strong>
            <span class="mfg-inline-sub">${
              enabled
                ? usingDlssFg
                  ? t('Active · DLSS Frame Gen unlocked for RTX 20/30/40')
                  : t('Ready · unlocks DLSS Frame Gen (2×–4×) on RTX 20/30/40')
                : t('Installed but turned off')
            }</span>
          </span>
        </div>
        <div class="mfg-inline-actions">
          ${
            !usingDlssFg
              ? `<button type="button" class="btn sm" data-action="apply-best-preset">${tx('Enable DLSS FG 2×')}</button>`
              : ''
          }
          ${renderSwitch('option', 'useMfgUnlocker', 'Toggle built-in MFG-Unlocker', enabled)}
        </div>
      </div>`
  }

  return `
    <div class="mfg-inline-bar is-missing">
      <div class="mfg-inline-info">
        <span class="dot warn"></span>
        <span>
          <strong>${tx('Unlock Native DLSS Frame Generation')}</strong>
          <span class="mfg-inline-sub">${tx('Install Streamline + built-in MFG-Unlocker (RTX 20/30/40) — much cleaner than FSR FG.')}</span>
        </span>
      </div>
      <div class="mfg-inline-actions">
        <button type="button" class="btn sm primary" data-action="install-dlss-fg">
          ${icons.download}<span>${tx('Install & Unlock')}</span>
        </button>
      </div>
    </div>`
}

function renderXessBannerOnPlay(): string {
  if (!state.runtimesChecked) return ''
  const up = settingValue('upscaler')
  const fg = settingValue('frame_generation')
  const fgActive = fg !== 'default' && fg !== 'off'
  const gen = settingValue('frame_generator')
  const wantsXess = up === 'xess' || (fgActive && gen === 'xess')
  if (!wantsXess) return ''
  const missing = state.packages.some(pkg => pkg.id === 'xess' && pkg.status === 'Missing')
  if (!missing) return ''
  const unavailable = !state.config.paths.larpExe
  const disabled = unavailable || state.runtimeBusy || isBusyProcess() || state.updateInstalling
  return `
    <div class="mfg-inline-bar is-missing">
      <div class="mfg-inline-info">
        <span class="dot warn"></span>
        <span>
          <strong>${tx('Intel XeSS 3.0.2 Runtime Required')}</strong>
          <span class="mfg-inline-sub">${tx('Download verified Intel XeSS SR + Frame Gen + XeLL DLLs in one click.')}</span>
        </span>
      </div>
      <div class="mfg-inline-actions">
        <button type="button" class="btn sm primary" data-runtime="xess" data-unavailable="${unavailable}"${disabled ? ' disabled' : ''}>
          ${icons.download}<span>${tx('Install XeSS')}</span>
        </button>
      </div>
    </div>`
}

function renderQuickGraphicsInner(): string {
  const up = settingValue('upscaler')
  const fg = settingValue('frame_generation')
  const generatorDisabled = getFieldDimState('frame_generator').disabled
  const gen = settingValue('frame_generator')

  const row = (label: string, hint: string, control: string): string => `
      <div class="quick-item">
        <div class="quick-copy">
          <span class="quick-label">${esc(label)}</span>
          <small class="quick-hint">${esc(hint)}</small>
        </div>
        <div class="quick-pair">${control}</div>
      </div>`

  return `
    <div class="quick-grid">
      ${row(
        t('Console profile'),
        t('Series S uses less video memory. Series X shows more detail.'),
        renderSegmentedHtml('option', 'console', state.config.launch.console, [
          { value: 'series-s', label: 'Series S' },
          { value: 'series-x', label: 'Series X' },
        ]),
      )}
      ${row(t('Resolution'), t('Size of the game window.'), renderResolutionSelectHtml('quick-resolution'))}
      ${row(
        t('Upscaler'),
        displayChoice('upscaler_mode') !== settingValue('upscaler_mode') && up !== 'off'
          ? t('DLAA is unavailable with these settings. Using Quality.')
          : t('Boosts FPS by rendering fewer pixels.'),
        renderSegmentedHtml('setting', 'upscaler', up, segmentedTitleControls.upscaler) +
          renderUpscalerModeSelectHtml('quick-upscaler-mode', up === 'off'),
      )}
      ${row(
        t('Frame generation'),
        !generatorDisabled && gen === 'xess' && !isIntelGpu()
          ? t('Intel XeSS runs at 2× on NVIDIA/AMD (3×/4× require Intel Arc).')
          : !generatorDisabled && gen === 'fsr'
            ? t('AMD FSR inserts 1 generated frame (2×) on any GPU.')
            : t('Adds extra frames for smoother motion.'),
        renderSegmentedHtml('setting', 'frame_generation', fg, frameGenerationOptions()) +
          renderSegmentedHtml('setting', 'frame_generator', gen, segmentedTitleControls.frame_generator, generatorDisabled),
      )}
      ${row(
        t('FPS cap'),
        t('Highest frame rate the game runs at.'),
        renderSegmentedHtml('setting', 'frame_rate', settingValue('frame_rate'), segmentedTitleControls.frame_rate),
      )}
    </div>
    ${renderXessBannerOnPlay()}
    ${renderMfgBannerOnPlay()}`
}

function updateQuickGraphics(): void {
  const host = el('quick-graphics-body')
  if (host) replaceContent(host, renderQuickGraphicsInner())
  views.updateChrome()
}

function renderFactsBarInner(): string {
  const gpuShort = compactGpuName(state.hardware?.gpu)
  const vram = state.hardware?.vramBytes != null ? formatBytes(state.hardware.vramBytes) : ''
  const gpuLine = vram ? `${gpuShort} · ${vram}` : gpuShort
  const gameName = state.config.paths.gameDir ? baseName(state.config.paths.gameDir) : t('Not set')
  const { verified: verifiedCount, recommended, pending } = selectedRuntimes()
  const totalCount = recommended.length
  const rtOk = state.runtimesChecked && totalCount > 0 && verifiedCount === totalCount
  const rtLabel = !state.runtimesChecked
    ? t('Checking runtimes…')
    : rtOk
      ? t('{0}/{1} runtimes verified', verifiedCount, totalCount)
      : pending.some(p => p.mismatched.length) ? t('Repair required') : t('Missing runtimes: {0}', totalCount - verifiedCount)

  return `
    <span class="fact-item" title="${esc(state.hardware?.gpu ?? '')}">
      <span class="dot ok"></span>
      <span>${esc(gpuLine)}</span>
    </span>
    <button type="button" class="fact-item clickable" id="fact-game" data-jump-settings="game" data-focus-path="gameDir" title="${esc(state.config.paths.gameDir)}">
      ${icons.folder}
      <span>${esc(gameName)}</span>
    </button>
    <button type="button" class="fact-item clickable" id="fact-runtimes" data-tab="Runtimes">
      <span class="dot ${!state.runtimesChecked ? 'hollow' : rtOk ? 'ok' : 'warn'}"></span>
      <span>${esc(rtLabel)}</span>
    </button>`
}

function updateFactsBar(): void {
  const bar = el('play-facts')
  if (bar) replaceContent(bar, renderFactsBarInner())
}

function renderPlay(): string {
  const setup = showFirstRun()
  // Prepare can run before the data folder is ready for Play.
  return `
    <div class="play-stack">
      <section id="crash-card" aria-labelledby="crash-title" hidden></section>
      ${setup ? renderFirstRunSetup() : `
      <section class="live-panel" id="hero-telemetry" aria-label="${tx('Live game stats')}" hidden>
        <div class="live-stat">
          <span class="live-stat-label">${tx('Frame rate')}</span>
          <span class="live-stat-val" id="telemetry-fps">—</span>
        </div>
        <div class="live-stat">
          <span class="live-stat-label">${tx('Frame time')}</span>
          <span class="live-stat-val" id="telemetry-ms">—</span>
        </div>
        <div class="live-stat">
          <span class="live-stat-label">${tx('Session')}</span>
          <span class="live-stat-val" id="telemetry-elapsed">00:00</span>
        </div>
      </section>`}
        <div class="callout" id="shader-result" hidden>
          <p class="callout-text" id="shader-result-text" role="status"></p>
          <button type="button" class="btn sm ghost" data-action="dismiss-shader-result">${tx('Dismiss')}</button>
        </div>
        <div class="shader-drawer" id="shader-drawer" aria-label="${tx('Shader preparation')}" hidden>
          <div class="shader-drawer-top">
            <div class="shader-drawer-title">
              <span class="dot live"></span>
              <span>${tx('Preparing Shaders')}</span>
              <span class="shader-drawer-msg" id="shader-msg">${tx('Starting…')}</span>
            </div>
            <div class="shader-drawer-right">
              <span class="shader-pct" id="shader-pct">…</span>
              <button type="button" class="btn sm" id="shader-cancel" data-action="stop-process">${tx('Cancel')}</button>
            </div>
          </div>
          <div class="progress-track indeterminate" id="shader-track" role="progressbar" aria-label="${tx('Shader preparation progress')}">
            <div class="progress-fill" id="shader-fill"></div>
          </div>
          <p class="callout-text" id="shader-compile-limit" role="status" hidden></p>
          <dl class="shader-counters">
            <div class="shader-counter"><dt id="shader-counter-label">${tx('Processed')}</dt><dd id="shader-c-translated">—</dd></div>
            <div class="shader-counter"><dt>${tx('Cached')}</dt><dd id="shader-c-cached">—</dd></div>
            <div class="shader-counter"><dt>${tx('Pipelines')}</dt><dd id="shader-c-pipelines">—</dd></div>
            <div class="shader-counter"><dt>${tx('Elapsed')}</dt><dd id="shader-c-elapsed">00:00</dd></div>
          </dl>
        </div>

      ${!setup ? `<section class="quick-card" aria-label="${tx('Quick graphics settings')}">
        <div class="section-head">
          <h2 class="section-title">${tx('Quick settings')}</h2>
          <button type="button" class="link-btn" data-jump-settings="graphics">
            <span>${tx('All settings')}</span>${icons.arrowRight}
          </button>
        </div>
        <div id="quick-graphics-body">${renderQuickGraphicsInner()}</div>
      </section>` : ''}

      ${setup ? '' : `<footer class="facts-bar" id="play-facts">${renderFactsBarInner()}</footer>`}
    </div>`
}

const playPage: Page = {
  render: renderPlay, restoreFocus: true,
  update() {
    updateCrashCard()
    updateHeroButtons()
    updateShaderDrawer()
  },
}

export {
  ingestLogMetrics,
  playPage,
  resetLiveMetrics,
  updateFactsBar,
  updateHeroLiveReadout,
  updateQuickGraphics,
  updateShaderDrawer,
}
