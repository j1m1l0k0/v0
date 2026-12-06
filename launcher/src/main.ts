import { invoke } from '@tauri-apps/api/core'
import { listen } from '@tauri-apps/api/event'
import { open } from '@tauri-apps/plugin-dialog'
import {
  advancedGroup,
  advancedGroups,
  categoryPills,
  icons,
  isBinarySwitchDef,
  launchFields,
  pathFields,
  runtimeHighlights,
  segmentedTitleControls,
  settingsSections,
  type LaunchFieldMeta,
  type SegmentedOption,
} from './controls'
import {
  applyThemeToDocument,
  buildThemeForPreset,
  contrastInkForHex,
  CORE_TOKEN_KEYS,
  detectActivePreset,
  formatCssTokensSnippet,
  getPreset,
  hasCustomTokenOverrides,
  isValidHex,
  normalizeHex,
  PALETTE_PRESETS,
  resolveEffectiveTokens,
  THEME_TOKENS,
} from './palette'
import type {
  Bootstrap,
  Config,
  Definition,
  Hardware,
  LaunchOptions,
  LiveTelemetry,
  LogFilter,
  LogLine,
  Package,
  PathCheckState,
  Paths,
  PresetId,
  ProcessKind,
  ProcessStatus,
  RuntimeProgress,
  SettingsCategory,
  ShaderStats,
  StoredLogLine,
  Tab,
  Values,
} from './types'
import './theme.css'
import './style.css'

const TABS: { id: Tab; label: string; icon: string }[] = [
  { id: 'Play', label: 'Play', icon: icons.play },
  { id: 'Settings', label: 'Settings', icon: icons.settings },
  { id: 'Runtimes', label: 'Runtimes', icon: icons.runtimes },
  { id: 'Console', label: 'Console', icon: icons.console },
]

const TITLE_CASE: Values = {
  default: 'Auto',
  dlss: 'DLSS',
  fsr: 'FSR',
  off: 'Off',
  on: 'On',
  boost: 'Boost',
  hardware: 'Hardware',
  quality: 'Quality',
  balanced: 'Balanced',
  performance: 'Perf',
  'ultra performance': 'Ultra Perf',
  '2x': '2×',
  '3x': '3×',
  '4x': '4×',
  low: 'Low',
  medium: 'Medium',
  high: 'High',
  ultra: 'Ultra',
  full: 'Full',
}

const MAX_LOG_LINES = 8000
const app = document.querySelector<HTMLDivElement>('#app')!

/* Application State */
let boot: Bootstrap
let config: Config
let tab: Tab = 'Play'
let hardware: Hardware | undefined
let values: Values = {}
let edits: Values = {}
let definitions = new Map<string, Definition>()
let process: ProcessStatus | undefined
let starting = false
let stopping = false
let runtimeBusy = false
let runtimeLoading = false
let runtimeProgress: RuntimeProgress | undefined
let packages: Package[] = []
let runtimesChecked = false
let runtimeRequest = 0
let settingsRequest = 0
let settingsBusy = false
let configQueue: Promise<void> = Promise.resolve()
let ready = false
let pathStates: Record<keyof Paths, PathCheckState> = {
  gameDir: { state: 'missing', detail: 'Checking…' },
  larpExe: { state: 'missing', detail: 'Checking…' },
  dataDir: { state: 'missing', detail: 'Checking…' },
  cacheDir: { state: 'missing', detail: 'Checking…' },
  bindings: { state: 'optional', detail: 'Optional' },
  shaderReplace: { state: 'optional', detail: 'Auto' },
}
let pathsCollapsed = false
let pathsCollapseUserSet = false
let notice: { text: string; error: boolean } | undefined
let logLines: StoredLogLine[] = []
let logFilter: LogFilter = 'all'
let autoScroll = true
let search = ''
let settingsCategory: SettingsCategory = 'all'
let advancedOpen = false
let paletteOpen = false
let tokensOpen = false
let colorSaveTimer: number | undefined
let copyFeedbackTimer: number | undefined

let telemetry: LiveTelemetry = { startedAt: null, fps: null, frameMs: null }
let shaderStats: ShaderStats = { translated: null, total: null, cached: null, pipelines: null }
let shaderPipelineSum = 0

/* ============================================================================
 * Utilities
 * ============================================================================ */

function el<T extends HTMLElement = HTMLElement>(id: string): T | null {
  return document.getElementById(id) as T | null
}

function esc(value: unknown): string {
  return String(value ?? '').replace(/[&<>"']/g, ch => ({
    '&': '&amp;',
    '<': '&lt;',
    '>': '&gt;',
    '"': '&quot;',
    "'": '&#39;',
  })[ch]!)
}

function displayToken(value: string): string {
  return TITLE_CASE[value] ?? value
}

function formatBytes(bytes: number): string {
  if (bytes >= 1024 ** 3) return (bytes / 1024 ** 3).toFixed(1).replace(/\.0$/, '') + ' GiB'
  if (bytes >= 1024 ** 2) return (bytes / 1024 ** 2).toFixed(1).replace(/\.0$/, '') + ' MiB'
  if (bytes >= 1024) return Math.round(bytes / 1024) + ' KiB'
  return bytes + ' B'
}

function formatDuration(ms: number): string {
  const totalSec = Math.max(0, Math.floor(ms / 1000))
  const hours = Math.floor(totalSec / 3600)
  const mins = Math.floor((totalSec % 3600) / 60)
  const secs = totalSec % 60
  const pad = (n: number) => String(n).padStart(2, '0')
  return hours > 0 ? `${pad(hours)}:${pad(mins)}:${pad(secs)}` : `${pad(mins)}:${pad(secs)}`
}

function formatTimestamp(): string {
  const d = new Date()
  const pad = (n: number) => String(n).padStart(2, '0')
  return `${pad(d.getHours())}:${pad(d.getMinutes())}:${pad(d.getSeconds())}`
}

function compactGpuName(gpu: string | null | undefined): string {
  if (!gpu) return hardware ? 'No GPU reported' : 'Detecting…'
  return gpu
    .replace(/\bNVIDIA\s+GeForce\s+/i, '')
    .replace(/\bAMD\s+Radeon\s+/i, 'Radeon ')
    .replace(/\bIntel\(R\)\s+/i, 'Intel ')
    .replace(/\(TM\)|\(R\)/g, '')
    .replace(/\s+/g, ' ')
    .trim()
}

function larpRootDir(): string {
  return config.paths.larpExe.replace(/[\\/][^\\/]+$/, '')
}

function pendingCount(): number {
  return Object.keys(edits).length
}

function isBusyProcess(): boolean {
  return starting || !!process?.active
}

function settingValue(key: string): string {
  return edits[key] ?? values[key] ?? 'default'
}

function isTitleModified(key: string): boolean {
  return settingValue(key) !== 'default'
}

function isLaunchModified(key: keyof LaunchOptions): boolean {
  return config.launch[key] !== boot.defaultLaunch[key]
}

function isFieldModified(key: string): boolean {
  if (key === 'resolution') return config.launch.resolution !== boot.defaultLaunch.resolution
  const def = definitions.get(key)
  if (def && !def.launchOnly) return isTitleModified(key)
  return isLaunchModified(key as keyof LaunchOptions)
}

function countCategoryModified(category: SettingsCategory): number {
  if (category === 'all') {
    let total = 0
    for (const sec of settingsSections) {
      for (const k of sec.fields) if (isFieldModified(k)) total++
    }
    for (const def of definitions.values()) {
      if (def.advanced && isTitleModified(def.key)) total++
    }
    return total
  }
  if (category === 'advanced') {
    let total = 0
    for (const def of definitions.values()) {
      if (def.advanced && isTitleModified(def.key)) total++
    }
    return total
  }
  const sec = settingsSections.find(s => s.id === category)
  if (!sec) return 0
  return sec.fields.reduce((acc, k) => acc + (isFieldModified(k) ? 1 : 0), 0)
}

/* ============================================================================
 * Notices & Persistence
 * ============================================================================ */

function setNotice(text?: unknown, error = false): void {
  notice = text === undefined || text === '' ? undefined : { text: String(text), error }
  renderNotice()
}

function renderNotice(): void {
  const host = el('notice')
  if (!host) return
  if (!notice) {
    host.hidden = true
    return
  }
  host.hidden = false
  host.classList.toggle('error', notice.error)
  host.innerHTML = `<span>${esc(notice.text)}</span>
    <button type="button" class="notice-close" data-action="dismiss-notice" aria-label="Dismiss notice">${icons.close}</button>`
}

function saveConfig(): Promise<void> {
  const snapshot = structuredClone(config)
  const write = configQueue.then(() => invoke<void>('save_config', { config: snapshot }))
  configQueue = write.catch(error => setNotice(error, true))
  return write
}

function scheduleColorSave(): void {
  window.clearTimeout(colorSaveTimer)
  colorSaveTimer = window.setTimeout(() => {
    void saveConfig().catch(() => undefined)
  }, 220)
}

/* ============================================================================
 * Live Process Log Parsing (FPS & Shader Prep Counters)
 * ============================================================================ */

function resetLiveMetrics(kind: ProcessKind): void {
  telemetry = { startedAt: Date.now(), fps: null, frameMs: null }
  if (kind === 'shaders') {
    shaderStats = { translated: null, total: null, cached: null, pipelines: null }
    shaderPipelineSum = 0
  }
}

function ingestLogMetrics(line: LogLine): void {
  const text = line.text
  if (process?.active && process.kind === 'play') {
    const fpsMatch = text.match(/\b(\d+(?:\.\d+)?)\s*fps(?:,\s*(\d+(?:\.\d+)?)\s*ms\/frame)?/i)
    if (fpsMatch) {
      const fps = Number.parseFloat(fpsMatch[1])
      if (Number.isFinite(fps)) telemetry.fps = fps
      if (fpsMatch[2]) {
        const ms = Number.parseFloat(fpsMatch[2])
        if (Number.isFinite(ms)) telemetry.frameMs = ms
      }
      updateHeroLiveReadout()
      updateTopbarLiveChip()
    }
  }

  if (process?.active && process.kind === 'shaders') {
    let changed = false
    const prog = text.match(/PROGRESS\s+(\d+)\/(\d+)/i)
    if (prog) {
      shaderStats.translated = Number.parseInt(prog[1], 10)
      shaderStats.total = Number.parseInt(prog[2], 10)
      changed = true
    }
    const progs = text.match(/programs\s+(\d+)\s+translated\s+of\s+(\d+)/i)
    if (progs) {
      shaderStats.translated = Number.parseInt(progs[1], 10)
      shaderStats.total = Number.parseInt(progs[2], 10)
      changed = true
    }
    const cachedKv = text.match(/(?:cached|cache\s*hits?)[=:\s]+(\d+)/i)
    if (cachedKv) {
      shaderStats.cached = Number.parseInt(cachedKv[1], 10)
      changed = true
    } else {
      const dups = text.match(/containers\s+\d+\s+\((\d+)\s+duplicates?\s+skipped\)/i)
      if (dups) {
        shaderStats.cached = Number.parseInt(dups[1], 10)
        changed = true
      }
    }
    const pipeKv = text.match(/pipelines[=:\s]+(\d+)/i)
    if (pipeKv) {
      shaderStats.pipelines = Number.parseInt(pipeKv[1], 10)
      changed = true
    } else {
      const dxilPipe = text.match(/(\d+)\s+pipelines\b/i)
      if (dxilPipe) {
        shaderPipelineSum += Number.parseInt(dxilPipe[1], 10)
        shaderStats.pipelines = shaderPipelineSum
        changed = true
      }
    }
    if (changed) updateShaderDrawer()
  }
}

/* ============================================================================
 * Chrome, Navigation & Live Indicator Updates
 * ============================================================================ */

function getTopbarSubtitle(): string {
  switch (tab) {
    case 'Play':
      return hardware?.gpu
        ? `${compactGpuName(hardware.gpu)}${hardware.vramBytes ? ' · ' + formatBytes(hardware.vramBytes) : ''}`
        : 'Local runtime & launch configuration'
    case 'Settings':
      return config.paths.dataDir
        ? config.paths.dataDir + '\\7952987A\\settings.ini'
        : 'Configure Data Directory to sync settings.ini'
    case 'Runtimes': {
      const verified = packages.filter(p => p.status === 'Verified').length
      return runtimesChecked ? `${verified} / ${packages.length} verified · SHA-256` : 'Official signed runtime libraries'
    }
    case 'Console':
      return `${logLines.length.toLocaleString()} lines captured`
  }
}

function updateTopbarLiveChip(): void {
  const chip = el('topbar-live-chip')
  if (!chip) return
  if (process?.active) {
    chip.hidden = false
    const label = el('topbar-live-label')
    if (label) {
      if (process.kind === 'play') {
        const elapsed = telemetry.startedAt ? formatDuration(Date.now() - telemetry.startedAt) : '00:00'
        const fpsPart = telemetry.fps != null ? ` · ${telemetry.fps.toFixed(0)} FPS` : ''
        label.textContent = `Running ${elapsed}${fpsPart}`
      } else if (process.kind === 'shaders') {
        const pct =
          process.done != null && process.total != null && process.total > 0
            ? ` ${Math.round((Math.min(process.done, process.total) / process.total) * 100)}%`
            : ''
        label.textContent = `Shaders${pct}`
      } else {
        label.textContent = 'NV Profile…'
      }
    }
  } else if (runtimeBusy) {
    chip.hidden = false
    const label = el('topbar-live-label')
    if (label) label.textContent = 'Installing runtimes…'
  } else {
    chip.hidden = true
  }
}

function updatePaletteTrigger(): void {
  const nameEl = el('palette-trigger-name')
  const swatchesEl = el('palette-trigger-swatches')
  if (!nameEl || !swatchesEl) return
  const active = detectActivePreset(config.theme)
  const custom = hasCustomTokenOverrides(config.theme)
  const preset = getPreset(active)
  const resolved = resolveEffectiveTokens(config.theme)
  nameEl.textContent = custom ? `${preset.name} *` : preset.name
  swatchesEl.innerHTML = [resolved.bg, resolved.surface, resolved.accent]
    .map(c => `<span class="swatch-dot" style="background:${c}"></span>`)
    .join('')
}

function updateChrome(): void {
  // Active nav states & badges
  for (const btn of document.querySelectorAll<HTMLButtonElement>('[data-tab]')) {
    const selected = btn.dataset.tab === tab
    btn.setAttribute('aria-selected', String(selected))
    btn.tabIndex = selected ? 0 : -1
  }

  // Settings unsaved badge in rail
  const settingsBadge = el('nav-badge-settings')
  if (settingsBadge) {
    const count = pendingCount()
    settingsBadge.hidden = count === 0
    settingsBadge.textContent = String(count)
  }

  // Runtimes missing badge in rail
  const runtimesBadge = el('nav-badge-runtimes')
  if (runtimesBadge) {
    const missing = packages.filter(p => p.status !== 'Verified').length
    if (!runtimesChecked || packages.length === 0) {
      runtimesBadge.hidden = true
    } else if (missing > 0) {
      runtimesBadge.hidden = false
      runtimesBadge.textContent = String(missing)
      runtimesBadge.classList.remove('accent')
    } else {
      runtimesBadge.hidden = true
    }
  }

  // Console live dot in rail
  const consoleDot = el('nav-dot-console')
  if (consoleDot) {
    consoleDot.hidden = !process?.active
  }

  // Rail footer status
  const statusDot = el('rail-status-dot')
  const statusText = el('rail-status-text')
  if (statusDot && statusText) {
    statusDot.className = 'dot'
    if (stopping) {
      statusDot.classList.add('warn')
      statusText.textContent = 'Stopping…'
    } else if (process?.active) {
      statusDot.classList.add('live')
      if (process.kind === 'play') {
        const elapsed = telemetry.startedAt ? formatDuration(Date.now() - telemetry.startedAt) : '00:00'
        statusText.textContent = `Running · ${elapsed}`
      } else if (process.kind === 'shaders') {
        const pct =
          process.done != null && process.total != null && process.total > 0
            ? ` · ${Math.round((Math.min(process.done, process.total) / process.total) * 100)}%`
            : ''
        statusText.textContent = `Shaders${pct}`
      } else {
        statusText.textContent = 'NV Profile…'
      }
    } else if (starting) {
      statusDot.classList.add('live')
      statusText.textContent = 'Starting…'
    } else if (runtimeBusy) {
      statusDot.classList.add('live')
      statusText.textContent = 'Installing…'
    } else if (process?.failed) {
      statusDot.classList.add('danger')
      statusText.textContent = 'Last run failed'
    } else if (ready) {
      statusDot.classList.add('ok')
      statusText.textContent = 'Ready to launch'
    } else {
      statusDot.classList.add('warn')
      statusText.textContent = 'Setup required'
    }
  }

  // Topbar title, subtitle, live chip, quick play button
  const titleEl = el('topbar-title')
  const metaEl = el('topbar-meta')
  if (titleEl) titleEl.textContent = tab
  if (metaEl) metaEl.textContent = getTopbarSubtitle()
  updateTopbarLiveChip()
  updatePaletteTrigger()

  const quickLaunch = el<HTMLButtonElement>('topbar-launch')
  if (quickLaunch) {
    quickLaunch.hidden = tab === 'Play'
    const isRunning = !!process?.active
    quickLaunch.innerHTML = isRunning
      ? `${icons.stop}<span>${process?.kind === 'play' ? 'Stop' : 'Cancel'}</span>`
      : `${icons.play}<span>${starting ? 'Starting…' : 'Play'}</span>`
    quickLaunch.disabled = stopping || starting || runtimeBusy || (!isRunning && !ready)
  }

  // Sync Play view hero buttons & shader drawer
  updateHeroButtons()
  updateShaderDrawer()

  // Sync Runtimes & Process buttons
  for (const btn of document.querySelectorAll<HTMLButtonElement>('[data-process]')) {
    btn.disabled = isBusyProcess() || runtimeBusy || !config.paths.larpExe
  }
  for (const btn of document.querySelectorAll<HTMLButtonElement>('[data-runtime]')) {
    btn.disabled = isBusyProcess() || runtimeBusy || btn.dataset.unavailable === 'true'
  }

  // Sync Settings Save / dirty state
  updateSettingsToolbarState()
}

/* ============================================================================
 * PLAY VIEW
 * ============================================================================ */

function formatUpscalerSummary(): string {
  const up = settingValue('upscaler')
  const mode = settingValue('upscaler_mode')
  if (up === 'off') return 'Native'
  const upLabel = up === 'default' ? 'Auto' : displayToken(up)
  const modeLabel = mode === 'default' ? 'Perf' : displayToken(mode)
  return `${upLabel} · ${modeLabel}`
}

function formatFrameGenSummary(): string {
  const fg = settingValue('frame_generation')
  if (fg === 'default' || fg === 'off') return 'Off'
  const gen = settingValue('frame_generator')
  const genLabel = gen === 'default' ? 'Auto' : displayToken(gen)
  return `${displayToken(fg)} · ${genLabel}`
}

function renderSpecStripInner(): string {
  const gpuShort = compactGpuName(hardware?.gpu)
  const gpuFull = hardware?.gpu ?? 'Detecting GPU…'
  const vram = hardware?.vramBytes != null ? formatBytes(hardware.vramBytes) : '—'
  const cores = hardware ? `${hardware.logicalCores} threads` : '—'
  const osShort = hardware?.os ?? 'Windows'
  const consoleVal = config.launch.console === 'series-s' ? 'Series S' : 'Series X'
  const resVal = config.launch.resolution === 'default' ? 'Default' : config.launch.resolution.replace('x', '×')
  const upscalerVal = formatUpscalerSummary()
  const rtVal = displayToken(config.launch.rt)
  const fgVal = formatFrameGenSummary()

  return `
    <div class="spec-cell" title="${esc(gpuFull)}">
      <span class="spec-label">GPU</span>
      <span class="spec-value">${esc(gpuShort)}</span>
      <span class="spec-sub">${esc(cores)}</span>
    </div>
    <div class="spec-cell" title="${esc(osShort)}">
      <span class="spec-label">VRAM</span>
      <span class="spec-value">${esc(vram)}</span>
      <span class="spec-sub">${esc(osShort.split('·')[0].trim())}</span>
    </div>
    <div class="spec-cell clickable" data-jump-settings="display" title="Open Display & Launch settings">
      <span class="spec-label">Console</span>
      <span class="spec-value">${esc(consoleVal)}</span>
      <span class="spec-sub">${esc(settingValue('frame_rate') === 'default' ? 'Auto FPS' : settingValue('frame_rate') + ' FPS cap')}</span>
    </div>
    <div class="spec-cell clickable" data-jump-settings="display" title="Open Display & Launch settings">
      <span class="spec-label">Resolution</span>
      <span class="spec-value">${esc(resVal)}</span>
      <span class="spec-sub">Output</span>
    </div>
    <div class="spec-cell clickable" data-jump-settings="upscaling" title="Open Upscaling & Frame Gen settings">
      <span class="spec-label">Upscaler</span>
      <span class="spec-value">${esc(upscalerVal)}</span>
      <span class="spec-sub">Preset ${esc(config.launch.dlssPreset === 'default' ? 'K' : config.launch.dlssPreset)}</span>
    </div>
    <div class="spec-cell clickable" data-jump-settings="performance" title="Open Performance & RT settings">
      <span class="spec-label">RT</span>
      <span class="spec-value">${esc(rtVal)}</span>
      <span class="spec-sub">${config.launch.perfOverlay ? 'Overlay on' : 'Ray tracing'}</span>
    </div>
    <div class="spec-cell clickable" data-jump-settings="upscaling" title="Open Upscaling & Frame Gen settings">
      <span class="spec-label">Frame Gen</span>
      <span class="spec-value">${esc(fgVal)}</span>
      <span class="spec-sub">Reflex ${esc(displayToken(settingValue('reflex')))}</span>
    </div>`
}

function updateSpecStrip(): void {
  const strip = el('spec-strip')
  if (strip) strip.innerHTML = renderSpecStripInner()
}

function updateHeroButtons(): void {
  const playBtn = el<HTMLButtonElement>('hero-play')
  if (!playBtn) return
  const isPlaying = !!process?.active && process.kind === 'play'
  const isOtherRunning = !!process?.active && process.kind !== 'play'

  if (isPlaying) {
    playBtn.innerHTML = `${icons.stop}<span>${stopping ? 'Stopping…' : 'Stop Game'}</span>`
    playBtn.disabled = stopping
  } else if (isOtherRunning) {
    playBtn.innerHTML = `${icons.stop}<span>${stopping ? 'Canceling…' : 'Cancel'}</span>`
    playBtn.disabled = stopping
  } else {
    playBtn.innerHTML = `${icons.play}<span>${starting ? 'Starting…' : 'Play'}</span>`
    playBtn.disabled = starting || runtimeBusy || !ready
  }

  const hintEl = el('hero-hint')
  if (hintEl) {
    const showHint = !process?.active && !starting && (!ready || runtimeBusy)
    hintEl.hidden = !showHint
    if (showHint) {
      hintEl.innerHTML = runtimeBusy
        ? `<span class="dot live"></span><span>Runtime installation in progress…</span>`
        : `<span class="dot warn"></span><span>Configure required paths below to play</span>`
    }
  }

  updateHeroLiveReadout()
}

function updateHeroLiveReadout(): void {
  const box = el('hero-telemetry')
  if (!box) return
  const show = !!process?.active && process.kind === 'play'
  box.hidden = !show
  if (!show) return

  const elapsedEl = el('telemetry-elapsed')
  const fpsEl = el('telemetry-fps')
  const msEl = el('telemetry-ms')
  if (elapsedEl) {
    elapsedEl.textContent = telemetry.startedAt ? formatDuration(Date.now() - telemetry.startedAt) : '00:00'
  }
  if (fpsEl) {
    fpsEl.textContent = telemetry.fps != null ? `${telemetry.fps.toFixed(1)} FPS` : '— FPS'
  }
  if (msEl) {
    msEl.textContent = telemetry.frameMs != null ? `${telemetry.frameMs.toFixed(1)} ms` : 'LIVE'
  }
}

function updateShaderDrawer(): void {
  const drawer = el('shader-drawer')
  if (!drawer) return
  const show = !!process?.active && process.kind === 'shaders'
  drawer.hidden = !show
  if (!show || !process) return

  const msgEl = el('shader-msg')
  const pctEl = el('shader-pct')
  const track = el('shader-track')
  const fill = el('shader-fill')
  const cTrans = el('shader-c-translated')
  const cCached = el('shader-c-cached')
  const cPipes = el('shader-c-pipelines')
  const cElapsed = el('shader-c-elapsed')
  const cancelBtn = el<HTMLButtonElement>('shader-cancel')

  if (msgEl) msgEl.textContent = process.message || 'Preparing shaders…'
  if (cancelBtn) cancelBtn.disabled = stopping

  const done = process.done ?? shaderStats.translated
  const total = process.total ?? shaderStats.total
  const hasDeterminate = done != null && total != null && total > 0
  const pct = hasDeterminate ? Math.min(100, Math.round((Math.min(done, total) / total) * 100)) : null

  if (pctEl) pctEl.textContent = pct != null ? `${pct}%` : '…'
  if (track && fill) {
    track.classList.toggle('indeterminate', !hasDeterminate)
    fill.style.width = pct != null ? `${pct}%` : '34%'
  }

  if (cTrans) {
    cTrans.textContent =
      done != null && total != null ? `${done.toLocaleString()} / ${total.toLocaleString()}` : done != null ? done.toLocaleString() : '—'
  }
  if (cCached) {
    cCached.textContent = shaderStats.cached != null ? shaderStats.cached.toLocaleString() : '—'
  }
  if (cPipes) {
    cPipes.textContent = shaderStats.pipelines != null ? shaderStats.pipelines.toLocaleString() : '—'
  }
  if (cElapsed) {
    cElapsed.textContent = telemetry.startedAt ? formatDuration(Date.now() - telemetry.startedAt) : '00:00'
  }
}

function renderPathStatusBadge(): { html: string; missingRequired: number } {
  const requiredKeys: (keyof Paths)[] = ['gameDir', 'larpExe', 'dataDir', 'cacheDir']
  const okCount = requiredKeys.filter(k => pathStates[k].state === 'ok').length
  const missingRequired = requiredKeys.length - okCount
  if (missingRequired === 0) {
    return {
      missingRequired: 0,
      html: `<span class="readiness-pill"><span class="dot ok"></span><span>${okCount}/${requiredKeys.length} Ready</span></span>`,
    }
  }
  return {
    missingRequired,
    html: `<span class="readiness-pill"><span class="dot warn"></span><span>${missingRequired} Missing</span></span>`,
  }
}

function renderPathsCardInner(): string {
  const summary = renderPathStatusBadge()
  const miniHtml = pathFields
    .slice(0, 5)
    .map(field => {
      const st = pathStates[field.key]
      const dotCls = st.state === 'ok' ? 'ok' : st.state === 'optional' ? 'hollow' : 'warn'
      return `<span class="mini-path-item"><span class="dot ${dotCls}"></span><span>${esc(field.shortLabel)}</span></span>`
    })
    .join('')

  const rowsHtml = pathFields
    .map(field => {
      const val = config.paths[field.key]
      const st = pathStates[field.key]
      const dotCls = st.state === 'ok' ? 'ok' : st.state === 'optional' ? 'hollow' : 'warn'
      const stateCls = st.state === 'ok' ? 'ok' : st.state === 'optional' ? '' : 'warn'
      const clearBtn =
        field.optional && val
          ? `<button type="button" class="btn sm icon-only ghost" data-clear-path="${field.key}" title="Clear ${esc(field.label)}" aria-label="Clear ${esc(field.label)}">${icons.close}</button>`
          : ''
      return `
        <div class="path-row" data-path-row="${field.key}">
          <div class="path-meta">
            <div class="path-label-line">
              <span class="dot ${dotCls}" id="path-dot-${field.key}"></span>
              <label for="path-${field.key}">${esc(field.label)}</label>
            </div>
            <span class="path-state-text ${stateCls}" id="path-state-${field.key}" title="${esc(st.detail)}">${esc(st.detail)}</span>
          </div>
          <div class="path-input-group">
            <input class="input" id="path-${field.key}" data-path="${field.key}" spellcheck="false"
              value="${esc(val)}" placeholder="${esc(field.help)}" title="${esc(val)}">
            ${clearBtn}
            <button type="button" class="btn sm" data-pick="${field.key}" aria-label="Browse for ${esc(field.label)}">${icons.folder}<span>Browse</span></button>
          </div>
        </div>`
    })
    .join('')

  return `
    <div class="card-head">
      <button type="button" class="paths-toggle" data-action="toggle-paths" aria-expanded="${!pathsCollapsed}">
        <span class="card-head-left">
          <span class="card-title">Paths</span>
          <span id="paths-readiness-pill">${summary.html}</span>
        </span>
        <span class="chevron">${icons.chevron}</span>
      </button>
    </div>
    <div class="paths-summary-mini" id="paths-summary-mini" ${pathsCollapsed ? '' : 'hidden'}>${miniHtml}</div>
    <div class="paths-list" id="paths-list" ${pathsCollapsed ? 'hidden' : ''}>${rowsHtml}</div>`
}

function updatePathStatusesInPlace(): void {
  const pill = el('paths-readiness-pill')
  if (pill) pill.innerHTML = renderPathStatusBadge().html

  const mini = el('paths-summary-mini')
  if (mini) {
    mini.innerHTML = pathFields
      .slice(0, 5)
      .map(field => {
        const st = pathStates[field.key]
        const dotCls = st.state === 'ok' ? 'ok' : st.state === 'optional' ? 'hollow' : 'warn'
        return `<span class="mini-path-item"><span class="dot ${dotCls}"></span><span>${esc(field.shortLabel)}</span></span>`
      })
      .join('')
  }

  for (const field of pathFields) {
    const st = pathStates[field.key]
    const dot = el('path-dot-' + field.key)
    const stateEl = el('path-state-' + field.key)
    if (dot) {
      dot.className = 'dot ' + (st.state === 'ok' ? 'ok' : st.state === 'optional' ? 'hollow' : 'warn')
    }
    if (stateEl) {
      stateEl.className = 'path-state-text ' + (st.state === 'ok' ? 'ok' : st.state === 'optional' ? '' : 'warn')
      stateEl.textContent = st.detail
      stateEl.title = st.detail
    }
  }
}

function renderPlay(): string {
  const envRight = boot?.configPath ? `Config · ${boot.configPath}` : ''
  const envLeft = hardware ? `${hardware.os} · ${hardware.logicalCores} logical cores` : 'Detecting hardware…'
  return `
    <div class="play-stack">
      <section class="hero-card" aria-label="Launch controls">
        <div class="hero-main">
          <div class="hero-actions">
            <button type="button" class="btn primary btn-hero-play" id="hero-play" data-action="hero-play">
              ${icons.play}<span>Play</span>
            </button>
            <button type="button" class="btn btn-hero-secondary" data-process="shaders">
              ${icons.shaders}<span>Prepare Shaders</span>
            </button>
            <button type="button" class="btn btn-hero-subtle" data-process="profile" title="Apply NVIDIA Shader Profile (larp nvprofile)">
              ${icons.spark}<span>NV Profile</span>
            </button>
          </div>
          <div class="hero-hint" id="hero-hint" hidden></div>
          <div class="hero-telemetry" id="hero-telemetry" hidden>
            <span class="dot live"></span>
            <div class="telemetry-block">
              <span class="telemetry-label">Elapsed</span>
              <span class="telemetry-val" id="telemetry-elapsed">00:00</span>
            </div>
            <span class="telemetry-divider" aria-hidden="true"></span>
            <div class="telemetry-block">
              <span class="telemetry-label" id="telemetry-ms">LIVE</span>
              <span class="telemetry-val" id="telemetry-fps">— FPS</span>
            </div>
          </div>
        </div>
        <div class="shader-drawer" id="shader-drawer" hidden>
          <div class="shader-drawer-top">
            <div class="shader-drawer-title">
              <span class="dot live"></span>
              <span>Preparing Shaders</span>
              <span class="shader-drawer-msg" id="shader-msg">Starting…</span>
            </div>
            <div class="shader-drawer-right">
              <span class="shader-pct" id="shader-pct">…</span>
              <button type="button" class="btn sm" id="shader-cancel" data-action="stop-process">Cancel</button>
            </div>
          </div>
          <div class="progress-track indeterminate" id="shader-track" role="progressbar" aria-label="Shader preparation progress">
            <div class="progress-fill" id="shader-fill"></div>
          </div>
          <dl class="shader-counters">
            <div class="shader-counter"><dt>Translated</dt><dd id="shader-c-translated">—</dd></div>
            <div class="shader-counter"><dt>Cached</dt><dd id="shader-c-cached">—</dd></div>
            <div class="shader-counter"><dt>Pipelines</dt><dd id="shader-c-pipelines">—</dd></div>
            <div class="shader-counter"><dt>Elapsed</dt><dd id="shader-c-elapsed">00:00</dd></div>
          </dl>
        </div>
      </section>

      <section class="spec-strip" id="spec-strip" aria-label="Hardware and active profile">
        ${renderSpecStripInner()}
      </section>

      <section class="card paths-card ${pathsCollapsed ? 'collapsed' : ''}" id="paths-card" aria-label="Configured paths">
        ${renderPathsCardInner()}
      </section>

      <footer class="env-footnote">
        <span id="env-hw-line">${esc(envLeft)}</span>
        <span title="${esc(boot?.configPath ?? '')}">${esc(envRight)}</span>
      </footer>
    </div>`
}

/* ============================================================================
 * SETTINGS VIEW
 * ============================================================================ */

function formatChoiceLabel(value: string): string {
  if (TITLE_CASE[value]) return TITLE_CASE[value]
  if (/^\d+x\d+$/.test(value)) return value.replace('x', '×')
  return value.charAt(0).toUpperCase() + value.slice(1)
}

function renderSegmentedHtml(
  kind: 'setting' | 'option',
  key: string,
  current: string,
  options: SegmentedOption[],
): string {
  return `<div class="segmented" role="group" aria-label="${esc(key)}">${options
    .map(opt => {
      const pressed = opt.matches ? opt.matches.includes(current) : current === opt.value
      return `<button type="button" class="seg-btn" data-seg-kind="${kind}" data-seg-key="${esc(key)}" data-seg-value="${esc(opt.value)}" aria-pressed="${pressed}">${esc(opt.label)}</button>`
    })
    .join('')}</div>`
}

function formatSliderReadout(key: string, val: string): { text: string; isDefault: boolean; index: number; min: number; max: number; pct: number } {
  if (key === 'upscaler_sharpening') {
    const steps = ['default', '0.1', '0.2', '0.3', '0.4', '0.5', '0.6', '0.7', '0.8', '0.9', '1']
    if (val === 'default') return { text: 'Off (Auto)', isDefault: true, index: 0, min: 0, max: 10, pct: 0 }
    if (val === 'off') return { text: 'Off', isDefault: false, index: 0, min: 0, max: 10, pct: 0 }
    const idx = Math.max(0, steps.indexOf(val))
    const numeric = Number.parseFloat(val)
    return {
      text: Number.isFinite(numeric) ? numeric.toFixed(1) : val,
      isDefault: false,
      index: idx,
      min: 0,
      max: 10,
      pct: (idx / 10) * 100,
    }
  }
  // gamma: 0..30 (default = 15 => 2.40)
  if (val === 'default') {
    return { text: 'Auto (2.40)', isDefault: true, index: 15, min: 0, max: 30, pct: 50 }
  }
  const num = Number.parseInt(val, 10)
  const clamped = Number.isFinite(num) ? Math.min(30, Math.max(0, num)) : 15
  const gammaVal = (clamped * 0.0533 + 1.6).toFixed(2)
  return {
    text: `${clamped} · ${gammaVal}γ`,
    isDefault: false,
    index: clamped,
    min: 0,
    max: 30,
    pct: (clamped / 30) * 100,
  }
}

function renderTitleSettingRow(def: Definition): string {
  const isRes = def.launchOnly && def.key === 'resolution'
  const current = isRes ? config.launch.resolution : settingValue(def.key)
  const modified = isRes ? isLaunchModified('resolution') : isTitleModified(def.key)
  const unsaved = !isRes && edits[def.key] !== undefined
  const id = 'setting-' + def.key

  let controlHtml = ''
  let cellClass = 'setting-control-cell'

  if (!isRes && (def.key === 'upscaler_sharpening' || def.key === 'gamma')) {
    const sl = formatSliderReadout(def.key, current)
    controlHtml = `
      <div class="slider-control">
        <input type="range" id="${id}" class="slider-input ${sl.isDefault ? 'is-default' : ''}"
          data-slider="${esc(def.key)}" min="${sl.min}" max="${sl.max}" step="1" value="${sl.index}"
          style="--fill:${sl.pct}%" aria-label="${esc(def.label)}">
        <span class="slider-readout ${sl.isDefault ? 'is-default' : ''}" id="slider-readout-${esc(def.key)}">${esc(sl.text)}</span>
      </div>`
  } else if (!isRes && segmentedTitleControls[def.key]) {
    controlHtml = renderSegmentedHtml('setting', def.key, current, segmentedTitleControls[def.key])
  } else if (!isRes && isBinarySwitchDef(def)) {
    controlHtml = renderSegmentedHtml('setting', def.key, current, [
      { value: 'default', label: 'Auto' },
      { value: 'off', label: 'Off' },
      { value: 'on', label: 'On' },
    ])
  } else {
    cellClass += ' wide'
    const defaultLabel = def.defaultDetail ? `Default (${def.defaultDetail})` : 'Default'
    const opts: [string, string][] = [
      ['default', defaultLabel],
      ...def.choices.map(choice => [choice, formatChoiceLabel(choice)] as [string, string]),
    ]
    const attr = isRes ? 'data-option="resolution"' : `data-setting="${esc(def.key)}"`
    controlHtml = `
      <div class="select-wrap">
        <select id="${id}" class="select-native" ${attr}>
          ${opts.map(([v, l]) => `<option value="${esc(v)}"${current === v ? ' selected' : ''}>${esc(l)}</option>`).join('')}
        </select>
        <span class="select-chevron">${icons.chevron}</span>
      </div>`
  }

  return `
    <div class="setting-row ${modified ? 'is-modified' : ''}" data-row-key="${esc(def.key)}">
      <div class="setting-info">
        <div class="setting-label-row">
          <label class="setting-label" for="${id}">${esc(def.label)}</label>
          <span class="mod-dot" title="Modified from default"></span>
          <span class="unsaved-tag" data-unsaved-for="${esc(def.key)}" ${unsaved ? '' : 'hidden'}>Unsaved</span>
        </div>
        <p class="setting-desc">${esc(def.description)}</p>
      </div>
      <div class="${cellClass}">
        <button type="button" class="btn sm icon-only ghost revert-btn"
          data-revert-kind="${isRes ? 'option' : 'setting'}" data-revert-key="${esc(def.key)}"
          title="Revert ${esc(def.label)} to default" aria-label="Revert ${esc(def.label)} to default">${icons.revert}</button>
        ${controlHtml}
      </div>
    </div>`
}

function renderLaunchFieldRow(field: LaunchFieldMeta): string {
  const id = field.control === 'dll' ? 'path-mfgUnlocker' : 'option-' + field.key
  const val = config.launch[field.key]
  const modified = isLaunchModified(field.key)

  if (field.control === 'dll') {
    const strVal = String(val ?? '')
    return `
      <div class="setting-row is-path-row ${modified ? 'is-modified' : ''}" data-row-key="${esc(field.key)}">
        <div class="setting-path-head">
          <div class="setting-info">
            <div class="setting-label-row">
              <label class="setting-label" for="${id}">${esc(field.label)}</label>
              <span class="mod-dot" title="Modified from default"></span>
            </div>
            <p class="setting-desc">${esc(field.description)}</p>
          </div>
          <button type="button" class="btn sm icon-only ghost revert-btn"
            data-revert-kind="option" data-revert-key="${esc(field.key)}"
            title="Clear ${esc(field.label)}" aria-label="Clear ${esc(field.label)}">${icons.revert}</button>
        </div>
        <div class="path-input-group">
          <input class="input" id="${id}" data-path="mfgUnlocker" spellcheck="false"
            value="${esc(strVal)}" placeholder="Optional · select .dll file" title="${esc(strVal)}">
          ${strVal ? `<button type="button" class="btn sm icon-only ghost" data-clear-path="mfgUnlocker" title="Clear MFG Unlocker" aria-label="Clear MFG Unlocker">${icons.close}</button>` : ''}
          <button type="button" class="btn sm" data-pick="mfgUnlocker">${icons.folder}<span>Browse</span></button>
        </div>
      </div>`
  }

  let controlHtml = ''
  let cellClass = 'setting-control-cell'

  if (field.control === 'segmented' && field.choices) {
    controlHtml = renderSegmentedHtml(
      'option',
      field.key,
      String(val),
      field.choices.map(([v, l]) => ({ value: v, label: l })),
    )
  } else if (field.control === 'select' && field.choices) {
    cellClass += ' wide'
    controlHtml = `
      <div class="select-wrap">
        <select id="${id}" class="select-native" data-option="${esc(field.key)}">
          ${field.choices.map(([v, l]) => `<option value="${esc(v)}"${String(val) === v ? ' selected' : ''}>${esc(l)}</option>`).join('')}
        </select>
        <span class="select-chevron">${icons.chevron}</span>
      </div>`
  } else if (field.control === 'toggle') {
    controlHtml = `
      <label class="switch">
        <input id="${id}" type="checkbox" data-option="${esc(field.key)}"${val ? ' checked' : ''}>
        <span class="switch-track"></span>
      </label>`
  } else {
    cellClass += ' num-cell'
    controlHtml = `
      <div class="num-wrap ${field.unit ? 'has-unit' : ''}">
        <input id="${id}" class="input" type="number" data-option="${esc(field.key)}"
          value="${val == null ? '' : esc(val)}"
          ${field.min != null ? `min="${field.min}"` : ''}
          ${field.max != null ? `max="${field.max}"` : ''}
          step="${field.control === 'integer' ? '1' : 'any'}"
          placeholder="${esc(field.placeholder ?? '')}">
        ${field.unit ? `<span class="num-unit">${esc(field.unit)}</span>` : ''}
      </div>`
  }

  return `
    <div class="setting-row ${modified ? 'is-modified' : ''}" data-row-key="${esc(field.key)}">
      <div class="setting-info">
        <div class="setting-label-row">
          <label class="setting-label" for="${id}">${esc(field.label)}</label>
          <span class="mod-dot" title="Modified from default"></span>
        </div>
        <p class="setting-desc">${esc(field.description)}</p>
      </div>
      <div class="${cellClass}">
        <button type="button" class="btn sm icon-only ghost revert-btn"
          data-revert-kind="option" data-revert-key="${esc(field.key)}"
          title="Revert ${esc(field.label)} to default" aria-label="Revert ${esc(field.label)} to default">${icons.revert}</button>
        ${controlHtml}
      </div>
    </div>`
}

function renderRtx30Callout(): string {
  const isNvidia = !hardware?.gpu || /nvidia|geforce|rtx|gtx/i.test(hardware.gpu)
  const presetLabel = isNvidia ? 'Apply DLSS + FSR 2×' : 'Apply FSR + FSR 2×'
  return `
    <div class="callout" role="note">
      <div class="callout-body">
        <span class="callout-icon">${icons.info}</span>
        <p class="callout-text">
          <strong>RTX 30-Series &amp; Universal Frame Gen:</strong> Select <strong>Upscaler: DLSS</strong>,
          <strong>Frame Generator: FSR</strong>, and <strong>Frame Generation: 2×</strong> to enable 2× Frame Gen on RTX 30-series or any GPU, or attach an optional MFG Unlocker DLL below.
        </p>
      </div>
      <button type="button" class="btn sm" data-action="apply-rtx30-fg">${esc(presetLabel)}</button>
    </div>`
}

function renderCategoryPillsHtml(): string {
  return categoryPills
    .map(pill => {
      const modCount = countCategoryModified(pill.id)
      const countBadge = modCount > 0 ? `<span class="filter-pill-count">${modCount}</span>` : ''
      return `<button type="button" class="filter-pill" data-category="${pill.id}" aria-pressed="${settingsCategory === pill.id}">
        <span>${esc(pill.label)}</span>${countBadge}
      </button>`
    })
    .join('')
}

function drawSettingsList(): void {
  const host = el('settings-sections')
  if (!host) return

  const words = search.toLowerCase().trim().split(/\s+/).filter(Boolean)
  const matches = (...parts: string[]): boolean => {
    if (!words.length) return true
    const hay = parts.join(' ').toLowerCase()
    return words.every(w => hay.includes(w))
  }

  const showSection = (id: SettingsCategory) =>
    words.length > 0 || settingsCategory === 'all' || settingsCategory === id

  let html = ''

  for (const section of settingsSections) {
    if (!showSection(section.id)) continue
    const rows = section.fields
      .map(key => {
        const def = definitions.get(key)
        if (def && matches(section.name, key, def.label, def.description, ...def.choices)) {
          return renderTitleSettingRow(def)
        }
        const lf = launchFields.find(f => f.key === key)
        if (
          lf &&
          matches(
            section.name,
            key,
            lf.label,
            lf.description,
            ...(lf.choices?.map(c => c[1]) ?? []),
          )
        ) {
          return renderLaunchFieldRow(lf)
        }
        return ''
      })
      .join('')

    if (!rows) continue

    const callout =
      section.id === 'upscaling' &&
      (!words.length || matches('rtx 30 series frame generation fsr dlss mfg unlocker'))
        ? renderRtx30Callout()
        : ''

    html += `
      <section class="card" data-section="${section.id}">
        <div class="card-head">
          <div class="card-head-left">
            <h2 class="card-title">${esc(section.name)}</h2>
            <span class="card-subtitle">${esc(section.description)}</span>
          </div>
        </div>
        ${callout}
        <div class="setting-rows">${rows}</div>
      </section>`
  }

  // Advanced title graphics (all 65 untested settings from settings.rs)
  if (showSection('advanced')) {
    const advancedDefs = [...definitions.values()].filter(def => def.advanced)
    let matchedCount = 0
    const groupsHtml = advancedGroups
      .map(group => {
        const defs = advancedDefs.filter(
          def =>
            advancedGroup(def) === group &&
            matches('advanced title graphics untested', group, def.key, def.label, def.description, ...def.choices),
        )
        if (!defs.length) return ''
        matchedCount += defs.length
        return `<div class="adv-group-title">${esc(group)} · ${defs.length}</div>
          <div class="setting-rows">${defs.map(renderTitleSettingRow).join('')}</div>`
      })
      .join('')

    if (groupsHtml) {
      if (settingsCategory === 'advanced') {
        html += `
          <section class="card" data-section="advanced">
            <div class="card-head">
              <div class="card-head-left">
                <h2 class="card-title">Advanced Title Graphics</h2>
                <span class="card-subtitle">${matchedCount} engine fields · host effect untested</span>
              </div>
            </div>
            ${groupsHtml}
          </section>`
      } else {
        const isOpen = words.length > 0 || advancedOpen
        html += `
          <details class="card adv-disclosure" id="advanced-disclosure"${isOpen ? ' open' : ''}>
            <summary>
              <span class="card-head-left">
                <span class="card-title">Advanced Title Graphics</span>
                <span class="card-subtitle">${matchedCount} untested engine settings</span>
              </span>
              <span class="chevron">${icons.chevron}</span>
            </summary>
            ${groupsHtml}
          </details>`
      }
    }
  }

  host.innerHTML =
    html ||
    `<div class="card empty-state">No settings match “${esc(search.trim())}”.</div>`
}

function updateSettingsToolbarState(): void {
  const dirtyPill = el('settings-dirty-pill')
  const saveBtn = el<HTMLButtonElement>('save-settings')
  const pillsHost = el('settings-pills')
  const clearBtn = el('search-clear')
  const count = pendingCount()

  if (dirtyPill) {
    dirtyPill.classList.toggle('has-edits', count > 0)
    dirtyPill.innerHTML =
      count > 0
        ? `<span class="dot"></span><span>${count} unsaved</span>`
        : `<span class="dot ok"></span><span>Synced</span>`
  }

  if (saveBtn) {
    saveBtn.disabled = settingsBusy || count === 0
    saveBtn.textContent = settingsBusy ? 'Saving…' : count > 0 ? `Save (${count})` : 'Save'
  }

  if (pillsHost) {
    pillsHost.innerHTML = renderCategoryPillsHtml()
  }

  if (clearBtn) {
    clearBtn.hidden = search.length === 0
  }
}

function syncRowVisualState(key: string): void {
  const row = document.querySelector<HTMLElement>(`.setting-row[data-row-key="${CSS.escape(key)}"]`)
  if (!row) return
  const modified = isFieldModified(key)
  row.classList.toggle('is-modified', modified)
  const unsavedTag = row.querySelector<HTMLElement>(`[data-unsaved-for="${CSS.escape(key)}"]`)
  if (unsavedTag) unsavedTag.hidden = edits[key] === undefined
}

function syncTitleControlInPlace(key: string): void {
  const current = settingValue(key)
  syncRowVisualState(key)

  // Segmented control
  const segBtns = document.querySelectorAll<HTMLButtonElement>(
    `button[data-seg-kind="setting"][data-seg-key="${CSS.escape(key)}"]`,
  )
  if (segBtns.length) {
    const meta = segmentedTitleControls[key]
    segBtns.forEach(btn => {
      const val = btn.dataset.segValue!
      const opt = meta?.find(o => o.value === val)
      const pressed = opt?.matches ? opt.matches.includes(current) : current === val
      btn.setAttribute('aria-pressed', String(pressed))
    })
    return
  }

  // Slider control
  const slider = document.querySelector<HTMLInputElement>(`input[data-slider="${CSS.escape(key)}"]`)
  if (slider) {
    const sl = formatSliderReadout(key, current)
    slider.value = String(sl.index)
    slider.style.setProperty('--fill', `${sl.pct}%`)
    slider.classList.toggle('is-default', sl.isDefault)
    const readout = el('slider-readout-' + key)
    if (readout) {
      readout.textContent = sl.text
      readout.classList.toggle('is-default', sl.isDefault)
    }
    return
  }

  // Dropdown select
  const sel = document.querySelector<HTMLSelectElement>(`select[data-setting="${CSS.escape(key)}"]`)
  if (sel && sel.value !== current) {
    sel.value = current
  }
}

function syncLaunchControlInPlace(key: keyof LaunchOptions): void {
  const val = config.launch[key]
  syncRowVisualState(key)

  const segBtns = document.querySelectorAll<HTMLButtonElement>(
    `button[data-seg-kind="option"][data-seg-key="${CSS.escape(key)}"]`,
  )
  if (segBtns.length) {
    segBtns.forEach(btn => {
      btn.setAttribute('aria-pressed', String(btn.dataset.segValue === String(val)))
    })
    return
  }

  if (key === 'mfgUnlocker') {
    const inp = el<HTMLInputElement>('path-mfgUnlocker')
    if (inp) inp.value = inp.title = String(val ?? '')
    return
  }

  const ctrl = document.querySelector<HTMLInputElement | HTMLSelectElement>(`[data-option="${CSS.escape(key)}"]`)
  if (!ctrl) return
  if (ctrl instanceof HTMLInputElement) {
    if (ctrl.type === 'checkbox') ctrl.checked = Boolean(val)
    else ctrl.value = val == null ? '' : String(val)
  } else {
    ctrl.value = String(val)
  }
}

function renderSettings(): string {
  return `
    <div class="settings-sticky">
      <div class="settings-bar-top">
        <div class="search-wrap">
          <span class="search-icon">${icons.search}</span>
          <input type="text" class="input" id="setting-search" value="${esc(search)}"
            placeholder="Search settings, upscalers, ray tracing…" autocomplete="off" spellcheck="false" aria-label="Search settings">
          <button type="button" class="search-clear" id="search-clear" data-action="clear-search" aria-label="Clear search"${search ? '' : ' hidden'}>${icons.close}</button>
        </div>
        <div class="settings-bar-actions">
          <span class="dirty-pill" id="settings-dirty-pill"></span>
          <button type="button" class="btn sm ghost" data-action="reload-settings" title="Reload settings.ini from disk">
            ${icons.refresh}<span>Reload</span>
          </button>
          <button type="button" class="btn sm" data-action="reset-settings">Reset Defaults</button>
          <button type="button" class="btn sm primary" id="save-settings" data-action="save-settings">Save</button>
        </div>
      </div>
      <div class="pill-bar" id="settings-pills" role="group" aria-label="Setting categories">
        ${renderCategoryPillsHtml()}
      </div>
    </div>
    <div class="settings-sections" id="settings-sections"></div>`
}

/* ============================================================================
 * RUNTIMES VIEW
 * ============================================================================ */

function runtimeFolderFor(pkg: Package): string {
  const root = larpRootDir()
  if (!root) return ''
  return pkg.folder ? `${root}\\${pkg.folder}` : root
}

function renderRuntimeBadgeHtml(status: string): string {
  if (status === 'Verified') {
    return `${icons.shieldCheck}<span>SHA-256 Verified</span>`
  }
  if (status === 'Downloading') {
    return `<span class="dot live"></span><span>Downloading</span>`
  }
  if (status === 'Installed') {
    return `<span class="dot warn"></span><span>Hash Mismatch</span>`
  }
  return `<span class="dot hollow"></span><span>Missing</span>`
}

function renderRuntimes(): string {
  const root = larpRootDir()
  const missingCount = packages.filter(p => p.status === 'Missing').length
  const verifiedCount = packages.filter(p => p.status === 'Verified').length
  const canInstallAll = missingCount > 0 && !!config.paths.larpExe

  const listHtml = packages.length
    ? packages
        .map(pkg => {
          const isDownloading = runtimeBusy && runtimeProgress?.id === pkg.id
          const status = isDownloading ? 'Downloading' : pkg.status
          const installLabel = pkg.status === 'Installed' ? 'Repair' : 'Install'
          const highlight = runtimeHighlights[pkg.id]
          const folderDisp = pkg.folder ? `${pkg.folder}\\` : '.\\'
          const dotCls =
            status === 'Verified'
              ? 'ok'
              : status === 'Downloading'
                ? 'live'
                : status === 'Installed'
                  ? 'warn'
                  : 'hollow'
          const missingNote = pkg.missing.length ? `Missing: ${pkg.missing.join(', ')}` : ''
          const mismatchNote = pkg.mismatched.length ? `SHA-256 differs: ${pkg.mismatched.join(', ')}` : ''

          return `
            <article class="runtime-row">
              <div class="runtime-info">
                <div class="runtime-title-line">
                  <span class="dot ${dotCls}" id="rt-dot-${esc(pkg.id)}"></span>
                  <h2 class="runtime-title">${esc(pkg.title)}</h2>
                  ${highlight ? `<span class="runtime-tag">${esc(highlight)}</span>` : ''}
                  <span class="runtime-folder-tag">${esc(folderDisp)}</span>
                </div>
                <p class="runtime-detail">${esc(pkg.detail)}</p>
                ${missingNote ? `<p class="runtime-files-note">${esc(missingNote)}</p>` : ''}
                ${mismatchNote ? `<p class="runtime-files-note">${esc(mismatchNote)}</p>` : ''}
              </div>
              <div class="runtime-actions">
                <span class="verify-badge" id="badge-${esc(pkg.id)}" data-status="${esc(status)}">${renderRuntimeBadgeHtml(status)}</span>
                ${
                  pkg.status !== 'Verified'
                    ? `<button type="button" class="btn sm primary" data-runtime="${esc(pkg.id)}" data-unavailable="${!config.paths.larpExe}">${icons.download}<span>${installLabel}</span></button>`
                    : ''
                }
                <button type="button" class="btn sm" data-runtime="import" data-package="${esc(pkg.id)}" data-unavailable="${!config.paths.larpExe}" title="Import local verified files">
                  ${icons.upload}<span>Import Local</span>
                </button>
                <button type="button" class="btn sm ghost" data-open-runtime-folder="${esc(pkg.id)}" ${!root ? 'disabled' : ''} title="Open ${esc(runtimeFolderFor(pkg) || 'runtime folder')}">
                  ${icons.folder}<span>Open Folder</span>
                </button>
              </div>
              <div class="runtime-progress-slot" id="progress-${esc(pkg.id)}" hidden>
                <div class="runtime-progress-meta">
                  <span id="progress-label-${esc(pkg.id)}"></span>
                  <span id="progress-pct-${esc(pkg.id)}"></span>
                </div>
                <div class="progress-track indeterminate" id="progress-track-${esc(pkg.id)}">
                  <div class="progress-fill" id="progress-fill-${esc(pkg.id)}"></div>
                </div>
              </div>
            </article>`
        })
        .join('')
    : `<div class="empty-state">${runtimeLoading ? 'Verifying local runtime SHA-256 digests…' : 'Configure larp.exe on the Play view to inspect runtimes.'}</div>`

  return `
    <div class="runtimes-stack">
      <section class="runtimes-header-bar">
        <div class="runtimes-summary">
          <div class="runtimes-summary-top">
            <span class="card-title">Official Signed Runtimes</span>
            <span class="readiness-pill">
              <span class="dot ${verifiedCount === packages.length && packages.length > 0 ? 'ok' : 'warn'}"></span>
              <span>${verifiedCount}/${packages.length || 5} Verified</span>
            </span>
          </div>
          <div class="runtimes-dir">
            <span class="runtimes-dir-text" title="${esc(root || 'Not configured')}">${esc(root || 'Configure larp.exe on the Play view to set runtime directory')}</span>
            ${root ? `<button type="button" class="btn sm icon-only ghost" data-action="copy-runtime-dir" title="Copy runtime folder path" aria-label="Copy runtime folder path">${icons.copy}</button>` : ''}
          </div>
        </div>
        <div class="runtimes-top-actions">
          <button type="button" class="btn sm" data-action="refresh-runtimes"${runtimeLoading ? ' disabled' : ''}>
            ${icons.refresh}<span>Recheck</span>
          </button>
          <button type="button" class="btn sm" data-open-runtime-folder="" ${!root ? 'disabled' : ''}>
            ${icons.folder}<span>Open Folder</span>
          </button>
          <button type="button" class="btn primary" data-runtime="all" data-unavailable="${!canInstallAll}">
            ${icons.download}<span>${missingCount > 0 ? `Install Missing Runtimes (${missingCount})` : 'All Runtimes Verified'}</span>
          </button>
        </div>
      </section>

      <section class="card" id="runtime-list" aria-label="Runtime packages">
        ${listHtml}
      </section>
    </div>`
}

function drawRuntimeProgress(): void {
  for (const pkg of packages) {
    const slot = el('progress-' + pkg.id)
    const badge = el('badge-' + pkg.id)
    const dot = el('rt-dot-' + pkg.id)
    if (!slot || !badge) continue

    const update = runtimeProgress
    if (runtimeBusy && update?.id === pkg.id) {
      slot.hidden = false
      badge.dataset.status = 'Downloading'
      badge.innerHTML = renderRuntimeBadgeHtml('Downloading')
      if (dot) dot.className = 'dot live'

      const labelEl = el('progress-label-' + pkg.id)
      const pctEl = el('progress-pct-' + pkg.id)
      const track = el('progress-track-' + pkg.id)
      const fill = el('progress-fill-' + pkg.id)

      const sizeText = update.total
        ? `${formatBytes(update.bytes)} / ${formatBytes(update.total)}`
        : update.bytes > 0
          ? formatBytes(update.bytes)
          : ''
      if (labelEl) labelEl.textContent = sizeText ? `${update.message} · ${sizeText}` : update.message

      const hasTotal = update.total != null && update.total > 0
      const pct = hasTotal ? Math.min(100, Math.round((Math.min(update.bytes, update.total!) / update.total!) * 100)) : null
      if (pctEl) pctEl.textContent = pct != null ? `${pct}%` : '…'
      if (track && fill) {
        track.classList.toggle('indeterminate', !hasTotal)
        fill.style.width = pct != null ? `${pct}%` : '34%'
      }
    } else {
      slot.hidden = true
      badge.dataset.status = pkg.status
      badge.innerHTML = renderRuntimeBadgeHtml(pkg.status)
      if (dot) {
        dot.className = 'dot ' + (pkg.status === 'Verified' ? 'ok' : pkg.status === 'Installed' ? 'warn' : 'hollow')
      }
    }
  }
}

/* ============================================================================
 * CONSOLE VIEW
 * ============================================================================ */

function filteredLogs(): StoredLogLine[] {
  if (logFilter === 'all') return logLines
  return logLines.filter(line => line.category === logFilter)
}

function logFilterCounts(): { all: number; game: number; shaders: number } {
  let game = 0
  let shaders = 0
  for (const line of logLines) {
    if (line.category === 'shaders') shaders++
    else game++
  }
  return { all: logLines.length, game, shaders }
}

function formatPlainLog(line: StoredLogLine): string {
  return `[${line.timestamp}] [${line.source}] ${line.text}\n`
}

function createLogRowElement(line: StoredLogLine): HTMLDivElement {
  const row = document.createElement('div')
  row.className = 'log-row'
  row.dataset.source = line.source

  const time = document.createElement('span')
  time.className = 'log-time'
  time.textContent = line.timestamp

  const src = document.createElement('span')
  src.className = 'log-src'
  src.textContent = line.source === 'stdout' ? 'OUT' : line.source === 'stderr' ? 'ERR' : 'SYS'

  const msg = document.createElement('span')
  msg.className = 'log-msg'
  msg.textContent = line.text

  row.append(time, src, msg)
  return row
}

function updateConsoleFilterCounts(): void {
  const counts = logFilterCounts()
  const cAll = el('log-count-all')
  const cGame = el('log-count-game')
  const cShaders = el('log-count-shaders')
  if (cAll) cAll.textContent = String(counts.all)
  if (cGame) cGame.textContent = String(counts.game)
  if (cShaders) cShaders.textContent = String(counts.shaders)
  if (tab === 'Console') {
    const meta = el('topbar-meta')
    if (meta) meta.textContent = getTopbarSubtitle()
  }
}

function renderConsole(): string {
  const counts = logFilterCounts()
  return `
    <div class="console-shell">
      <div class="console-toolbar">
        <div class="pill-bar" role="group" aria-label="Console output filter">
          <button type="button" class="filter-pill" data-log-filter="all" aria-pressed="${logFilter === 'all'}">
            <span>All</span><span class="filter-pill-count" id="log-count-all">${counts.all}</span>
          </button>
          <button type="button" class="filter-pill" data-log-filter="game" aria-pressed="${logFilter === 'game'}">
            <span>Game</span><span class="filter-pill-count" id="log-count-game">${counts.game}</span>
          </button>
          <button type="button" class="filter-pill" data-log-filter="shaders" aria-pressed="${logFilter === 'shaders'}">
            <span>Shaders</span><span class="filter-pill-count" id="log-count-shaders">${counts.shaders}</span>
          </button>
        </div>
        <div class="console-actions">
          <button type="button" class="filter-pill" id="toggle-autoscroll" data-action="toggle-autoscroll" aria-pressed="${autoScroll}">
            <span>Auto-scroll</span>
          </button>
          <button type="button" class="btn sm" id="copy-logs-btn" data-action="copy-logs">${icons.copy}<span>Copy</span></button>
          <button type="button" class="btn sm" data-action="clear-logs">Clear</button>
          <button type="button" class="btn sm" data-action="open-logs">${icons.folder}<span>Open Logs Folder</span></button>
        </div>
      </div>
      <div class="console-surface">
        <div class="console-output" id="log-console" role="log" aria-label="Process output" tabindex="0"></div>
        <button type="button" class="btn sm primary jump-latest" id="jump-latest" data-action="jump-latest" hidden>Jump to latest</button>
      </div>
    </div>`
}

function appendConsoleLines(lines: StoredLogLine[], reset = false): void {
  const output = el('log-console')
  if (!output) return

  const matching = logFilter === 'all' ? lines : lines.filter(l => l.category === logFilter)

  if (reset) {
    output.replaceChildren()
    if (!matching.length) {
      output.innerHTML = `<div class="console-empty">No ${logFilter === 'all' ? '' : logFilter + ' '}output yet. Launch the game or prepare shaders to stream live logs.</div>`
      return
    }
  } else {
    if (!matching.length) return
    const empty = output.querySelector('.console-empty')
    if (empty) empty.remove()
  }

  const fragment = document.createDocumentFragment()
  for (const line of matching) {
    fragment.append(createLogRowElement(line))
  }
  output.append(fragment)

  while (output.childElementCount > MAX_LOG_LINES) {
    output.firstElementChild?.remove()
  }

  if (autoScroll) {
    output.scrollTop = output.scrollHeight
    const jump = el('jump-latest')
    if (jump) jump.hidden = true
  }
}

/* ============================================================================
 * PALETTE STUDIO (Slide-over Drawer)
 * ============================================================================ */

function setPaletteOpen(next: boolean): void {
  paletteOpen = next
  const drawer = el('palette-drawer')
  const backdrop = el('drawer-backdrop')
  const trigger = el('palette-trigger')
  if (drawer) {
    drawer.classList.toggle('open', next)
    drawer.setAttribute('aria-hidden', String(!next))
  }
  if (backdrop) backdrop.classList.toggle('open', next)
  if (trigger) trigger.setAttribute('aria-expanded', String(next))

  if (next) {
    drawPaletteDrawer()
    window.setTimeout(() => {
      drawer?.querySelector<HTMLElement>('button, input')?.focus()
    }, 50)
  } else {
    trigger?.focus()
  }
}

function drawPaletteDrawer(): void {
  const body = el('palette-drawer-body')
  const resetBtn = el<HTMLButtonElement>('palette-reset-btn')
  if (!body) return

  const activePreset = detectActivePreset(config.theme)
  const custom = hasCustomTokenOverrides(config.theme)
  const resolved = resolveEffectiveTokens(config.theme)

  const presetsHtml = PALETTE_PRESETS.map(preset => {
    const isPressed = preset.id === activePreset && !custom
    return `
      <button type="button" class="preset-card" data-preset="${preset.id}" aria-pressed="${isPressed}">
        <span class="preset-card-left">
          <span class="preset-chip" aria-hidden="true">
            <span style="background:${preset.tokens.bg}"></span>
            <span style="background:${preset.tokens.surface}"></span>
            <span style="background:${preset.tokens.accent}"></span>
          </span>
          <span>
            <span class="preset-name">${esc(preset.name)}</span><br>
            <span class="preset-tagline">${esc(preset.tagline)}</span>
          </span>
        </span>
        <span class="preset-check">${icons.check}</span>
      </button>`
  }).join('')

  const coreHtml = CORE_TOKEN_KEYS.map(key => {
    const meta = THEME_TOKENS.find(t => t.key === key)!
    const val = resolved[key]
    return `
      <div class="swatch-field">
        <span class="swatch-field-label">${esc(meta.label)}</span>
        <div class="swatch-input-row">
          <input type="color" class="swatch-picker" data-swatch-picker="${key}" value="${val}" aria-label="${esc(meta.label)} color picker">
          <input type="text" class="swatch-hex" data-swatch-hex="${key}" value="${val}" maxlength="7" spellcheck="false" aria-label="${esc(meta.label)} hex">
        </div>
      </div>`
  }).join('')

  const allTokensHtml = THEME_TOKENS.map(meta => {
    const val = resolved[meta.key]
    return `
      <div class="token-row">
        <span class="token-row-label" title="--${meta.key}">${esc(meta.label)}</span>
        <input type="color" class="swatch-picker" data-swatch-picker="${meta.key}" value="${val}" aria-label="${esc(meta.label)} picker">
        <input type="text" class="swatch-hex" data-swatch-hex="${meta.key}" value="${val}" maxlength="7" spellcheck="false" aria-label="${esc(meta.label)} hex">
      </div>`
  }).join('')

  body.innerHTML = `
    <div>
      <div class="drawer-section-label">Monochrome Presets</div>
      <div class="preset-list">${presetsHtml}</div>
    </div>
    <div>
      <div class="drawer-section-label">Quick Swatches</div>
      <div class="swatch-grid">${coreHtml}</div>
    </div>
    <details class="tokens-disclosure" id="palette-tokens-disclosure"${tokensOpen ? ' open' : ''}>
      <summary>
        <span>All 14 CSS Tokens</span>
        <span class="chevron">${icons.chevron}</span>
      </summary>
      <div class="token-list">${allTokensHtml}</div>
    </details>`

  if (resetBtn) {
    resetBtn.textContent = custom ? 'Reset Overrides' : 'Reset Default'
    resetBtn.disabled = !custom && activePreset === 'obsidian'
  }
}

function applyTokenColorChange(tokenKey: string, hexValue: string, fromCoreAccent = false): void {
  const normalized = normalizeHex(hexValue)
  if (!isValidHex(normalized)) return

  // Preserve Ink base colors if user starts tweaking from Ink
  if (detectActivePreset(config.theme) === 'ink') {
    const inkTokens = getPreset('ink').tokens
    config.theme.colors = { ...inkTokens, ...config.theme.colors }
  }

  config.theme.colors[tokenKey] = normalized

  // Keep primary Accent button text legible automatically when picking a new Accent swatch
  if (fromCoreAccent && tokenKey === 'accent') {
    const autoInk = contrastInkForHex(normalized)
    config.theme.colors['accent-fg'] = autoInk
    for (const input of document.querySelectorAll<HTMLInputElement>(
      `[data-swatch-picker="accent-fg"], [data-swatch-hex="accent-fg"]`,
    )) {
      input.value = autoInk
      input.removeAttribute('aria-invalid')
    }
  }

  // Sync paired picker/hex controls for the same token
  for (const input of document.querySelectorAll<HTMLInputElement>(
    `[data-swatch-picker="${CSS.escape(tokenKey)}"], [data-swatch-hex="${CSS.escape(tokenKey)}"]`,
  )) {
    if (document.activeElement !== input) input.value = normalized
    input.removeAttribute('aria-invalid')
  }

  applyThemeToDocument(config.theme)
  updatePaletteTrigger()

  // Update preset card pressed states and reset button without re-rendering inputs
  const activePreset = detectActivePreset(config.theme)
  const custom = hasCustomTokenOverrides(config.theme)
  for (const btn of document.querySelectorAll<HTMLButtonElement>('.preset-card[data-preset]')) {
    btn.setAttribute('aria-pressed', String(btn.dataset.preset === activePreset && !custom))
  }
  const resetBtn = el<HTMLButtonElement>('palette-reset-btn')
  if (resetBtn) {
    resetBtn.textContent = custom ? 'Reset Overrides' : 'Reset Default'
    resetBtn.disabled = !custom && activePreset === 'obsidian'
  }

  scheduleColorSave()
}

/* ============================================================================
 * Main View Renderer
 * ============================================================================ */

function renderPane(): void {
  const canvas = el('canvas')
  const pane = el('pane')
  if (!canvas || !pane) return

  canvas.classList.toggle('is-console', tab === 'Console')
  pane.setAttribute('aria-labelledby', 'tab-' + tab)

  switch (tab) {
    case 'Play':
      pane.innerHTML = renderPlay()
      break
    case 'Settings':
      pane.innerHTML = renderSettings()
      drawSettingsList()
      break
    case 'Runtimes':
      pane.innerHTML = renderRuntimes()
      drawRuntimeProgress()
      break
    case 'Console':
      pane.innerHTML = renderConsole()
      appendConsoleLines(logLines, true)
      wireConsoleScroll()
      break
  }

  updateChrome()
}

function wireConsoleScroll(): void {
  const output = el('log-console')
  if (!output) return
  output.addEventListener('scroll', () => {
    const atBottom = output.scrollHeight - output.scrollTop - output.clientHeight < 36
    const jump = el('jump-latest')
    if (!atBottom && autoScroll) {
      autoScroll = false
      const btn = el('toggle-autoscroll')
      if (btn) btn.setAttribute('aria-pressed', 'false')
      if (jump) jump.hidden = false
    } else if (atBottom && !autoScroll) {
      if (jump) jump.hidden = true
    }
  })
}

/* ============================================================================
 * Backend Data Sync & IPC Actions
 * ============================================================================ */

async function refreshReady(): Promise<void> {
  const allKeys: (keyof Paths)[] = ['gameDir', 'larpExe', 'dataDir', 'cacheDir', 'bindings', 'shaderReplace']
  const requiredKeys: (keyof Paths)[] = ['gameDir', 'larpExe', 'dataDir', 'cacheDir']
  const snapshot = allKeys.map(k => config.paths[k])

  const results = await Promise.allSettled(
    allKeys.map((key, i) => invoke<void>('check_path', { key, path: snapshot[i] })),
  )

  // Abort if paths mutated while checks were in flight
  if (allKeys.some((k, i) => config.paths[k] !== snapshot[i])) return

  allKeys.forEach((key, i) => {
    const field = pathFields.find(f => f.key === key)!
    const raw = snapshot[i]
    const res = results[i]
    if (res.status === 'fulfilled') {
      if (field.optional && !raw) {
        pathStates[key] = { state: 'optional', detail: key === 'shaderReplace' ? 'Auto' : 'Optional' }
      } else {
        pathStates[key] = { state: 'ok', detail: field.optional ? 'Active' : 'Configured' }
      }
    } else {
      const reason = String(res.reason ?? 'Invalid path')
      pathStates[key] = {
        state: raw ? 'error' : 'missing',
        detail: raw ? reason : 'Not configured',
      }
    }
  })

  ready = requiredKeys.every(k => pathStates[k].state === 'ok')
  if (!ready) {
    pathsCollapsed = false
  } else if (!pathsCollapseUserSet) {
    try {
      pathsCollapsed = window.localStorage.getItem('larp.pathsCollapsed') === '1'
    } catch {
      pathsCollapsed = false
    }
  }
  const pathsCard = el('paths-card')
  if (pathsCard) {
    pathsCard.classList.toggle('collapsed', pathsCollapsed)
    const toggleBtn = pathsCard.querySelector<HTMLButtonElement>('[data-action="toggle-paths"]')
    if (toggleBtn) toggleBtn.setAttribute('aria-expanded', String(!pathsCollapsed))
    const mini = el('paths-summary-mini')
    const list = el('paths-list')
    if (mini) mini.hidden = !pathsCollapsed
    if (list) list.hidden = pathsCollapsed
  }
  updatePathStatusesInPlace()
  updateChrome()
}

function applySettingsSnapshot(snapshot: Values): void {
  const changed = JSON.stringify(snapshot) !== JSON.stringify(values)
  values = snapshot
  if (!changed) return

  if (tab === 'Settings') {
    for (const def of definitions.values()) {
      if (!def.launchOnly) syncTitleControlInPlace(def.key)
    }
    updateSettingsToolbarState()
  } else if (tab === 'Play') {
    updateSpecStrip()
  }
}

async function refreshSettings(report = false): Promise<void> {
  if (settingsBusy || !config.paths.dataDir) return
  const request = ++settingsRequest
  try {
    const snapshot = await invoke<Values>('load_settings', { dataDir: config.paths.dataDir })
    if (request !== settingsRequest) return
    applySettingsSnapshot(snapshot)
    if (report) {
      setNotice(
        pendingCount() > 0
          ? 'Reloaded settings.ini from disk (unsaved edits preserved).'
          : 'Reloaded settings.ini from disk.',
      )
    }
  } catch (error) {
    if (report && request === settingsRequest) setNotice(error, true)
  }
}

function clearSavedEdits(snapshot: Values): void {
  for (const [key, val] of Object.entries(snapshot)) {
    if (edits[key] === val) delete edits[key]
  }
}

async function writeSettings(): Promise<boolean> {
  if (settingsBusy) return false
  if (pendingCount() === 0) return true
  settingsBusy = true
  settingsRequest++
  updateSettingsToolbarState()
  const snapshot = { ...edits }
  try {
    const result = await invoke<Values>('save_settings', { dataDir: config.paths.dataDir, changes: snapshot })
    clearSavedEdits(snapshot)
    applySettingsSnapshot(result)
    // Refresh row unsaved pills cleanly
    for (const key of Object.keys(snapshot)) syncRowVisualState(key)
    setNotice('Saved settings.ini.')
    return true
  } catch (error) {
    setNotice(error, true)
    return false
  } finally {
    settingsBusy = false
    updateChrome()
  }
}

async function changePath(key: keyof Paths | 'mfgUnlocker', value: string): Promise<void> {
  const previous = key === 'mfgUnlocker' ? config.launch.mfgUnlocker : config.paths[key]
  if (value === previous) return
  const input = el<HTMLInputElement>('path-' + key)
  try {
    await invoke<void>('check_path', { key, path: value })
    if (key === 'dataDir' && !(await writeSettings())) {
      if (input) input.value = previous
      return
    }
    if (key === 'mfgUnlocker') config.launch.mfgUnlocker = value
    else config.paths[key] = value
    if (input) input.value = input.title = value
    setNotice()
    await saveConfig()

    if (key === 'dataDir') {
      settingsRequest++
      applySettingsSnapshot({})
      await refreshSettings()
    }
    if (key === 'larpExe') {
      packages = []
      runtimesChecked = false
      runtimeRequest++
      void refreshRuntimes(tab === 'Runtimes')
    }
    if (key === 'mfgUnlocker') {
      syncLaunchControlInPlace('mfgUnlocker')
      if (tab === 'Settings') {
        drawSettingsList()
        updateSettingsToolbarState()
      }
    } else if (tab === 'Play') {
      const card = el('paths-card')
      if (card) card.innerHTML = renderPathsCardInner()
    }
    await refreshReady()
  } catch (error) {
    if (input && (key === 'mfgUnlocker' ? config.launch.mfgUnlocker : config.paths[key]) === previous) {
      input.value = previous
    }
    setNotice(error, true)
  }
}

async function pickPath(key: keyof Paths | 'mfgUnlocker'): Promise<void> {
  const field = pathFields.find(f => f.key === key)
  const ext = key === 'mfgUnlocker' ? 'dll' : field?.ext
  const current = key === 'mfgUnlocker' ? config.launch.mfgUnlocker : config.paths[key]
  const chosen = await open({
    title: 'Select ' + (field?.label ?? 'MFG Unlocker DLL'),
    directory: !ext,
    multiple: false,
    defaultPath: current || undefined,
    filters: ext ? [{ name: ext.toUpperCase() + ' files', extensions: [ext] }] : undefined,
  })
  if (typeof chosen === 'string') await changePath(key, chosen)
}

async function launchProcess(kind: ProcessKind): Promise<void> {
  if (isBusyProcess() || runtimeBusy || settingsBusy) return
  if (kind === 'play' && !ready) return
  starting = true
  resetLiveMetrics(kind)
  updateChrome()
  setNotice()

  const snapshot = kind === 'play' ? { ...edits } : {}
  try {
    await configQueue
    await invoke<void>('start_process', { config, kind, changes: snapshot })
    if (kind === 'play') {
      clearSavedEdits(snapshot)
      await refreshSettings()
      for (const key of Object.keys(snapshot)) syncRowVisualState(key)
    }
  } catch (error) {
    telemetry.startedAt = null
    setNotice(error, true)
  } finally {
    starting = false
    updateChrome()
  }
}

async function stopProcess(): Promise<void> {
  if (stopping || !process?.active) return
  stopping = true
  updateChrome()
  try {
    await invoke<void>('stop_process')
  } catch (error) {
    stopping = false
    setNotice(error, true)
    updateChrome()
  }
}

async function refreshRuntimes(rerender = true): Promise<void> {
  const request = ++runtimeRequest
  runtimeLoading = true
  if (rerender && tab === 'Runtimes') renderPane()
  try {
    const next = await invoke<Package[]>('runtime_status', { larpExe: config.paths.larpExe })
    if (request === runtimeRequest) {
      packages = next
      runtimesChecked = true
    }
  } catch (error) {
    if (request === runtimeRequest && rerender) setNotice(error, true)
  } finally {
    if (request === runtimeRequest) {
      runtimeLoading = false
      if (tab === 'Runtimes') renderPane()
      else updateChrome()
    }
  }
}

async function runRuntimeAction(act: string, id?: string): Promise<void> {
  if (runtimeBusy || isBusyProcess() || !config.paths.larpExe) return
  let files: string[] = []
  if (act === 'import') {
    const selection = await open({
      title: 'Import official runtime files',
      multiple: true,
      filters: [{ name: 'Runtime files', extensions: ['dll', 'zip', 'nupkg', 'txt'] }],
    })
    files = Array.isArray(selection) ? selection : selection ? [selection] : []
    if (!files.length || runtimeBusy || isBusyProcess()) return
  }

  runtimeBusy = true
  runtimeRequest++
  runtimeLoading = false
  runtimeProgress = {
    id: id ?? (act === 'all' ? '' : act),
    message: 'Preparing…',
    bytes: 0,
    total: null,
  }
  updateChrome()
  drawRuntimeProgress()
  setNotice()

  try {
    const larpExe = config.paths.larpExe
    packages =
      act === 'import'
        ? await invoke<Package[]>('import_runtime', { larpExe, id, files })
        : await invoke<Package[]>('install_runtimes', { larpExe, id: act === 'all' ? null : act })
    runtimesChecked = true
    setNotice(act === 'import' ? 'Verified and imported runtime files.' : 'Runtime installation complete.')
  } catch (error) {
    setNotice(error, true)
    await refreshRuntimes(false)
  } finally {
    runtimeBusy = false
    runtimeProgress = undefined
    if (tab === 'Runtimes') renderPane()
    else updateChrome()
  }
}

async function openRuntimeFolderDialog(pkgId: string): Promise<void> {
  const root = larpRootDir()
  if (!root) return
  const pkg = packages.find(p => p.id === pkgId)
  const targetDir = pkg && pkg.status !== 'Missing' && pkg.folder ? `${root}\\${pkg.folder}` : root
  try {
    await open({
      title: pkg ? `${pkg.title} — ${targetDir}` : `Runtime Directory — ${root}`,
      directory: true,
      multiple: false,
      defaultPath: targetDir,
    })
  } catch {
    // Fallback to root if subfolder hasn't been created yet
    await open({
      title: `Runtime Directory — ${root}`,
      directory: true,
      multiple: false,
      defaultPath: root,
    })
  }
}

/* ============================================================================
 * Settings Mutation Helpers
 * ============================================================================ */

function setTitleSettingEdit(key: string, nextValue: string): void {
  const diskVal = values[key] ?? 'default'
  if (nextValue === diskVal) delete edits[key]
  else edits[key] = nextValue
  syncTitleControlInPlace(key)
  updateChrome()
}

function setLaunchOptionValue(key: keyof LaunchOptions, value: string | boolean | number | null): void {
  Object.assign(config.launch, { [key]: value })
  syncLaunchControlInPlace(key)
  updateSettingsToolbarState()
  void saveConfig().catch(() => undefined)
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
    setNotice(`Enter a valid number for ${field?.label ?? key}.`, true)
    return
  }
  setLaunchOptionValue(key, value)
}

function selectTab(next: Tab, focus = false): void {
  if (tab !== next) {
    tab = next
    if (notice && !notice.error) setNotice()
    renderPane()
    const canvas = el('canvas')
    if (canvas) canvas.scrollTop = 0
    if (tab === 'Settings' || tab === 'Play') void refreshSettings()
    if (tab === 'Runtimes' && !runtimeBusy) void refreshRuntimes()
  }
  if (focus) el('tab-' + next)?.focus()
}

function applyRtx30Preset(): void {
  const isNvidia = !hardware?.gpu || /nvidia|geforce|rtx|gtx/i.test(hardware.gpu)
  setTitleSettingEdit('upscaler', isNvidia ? 'dlss' : 'fsr')
  setTitleSettingEdit('frame_generator', 'fsr')
  setTitleSettingEdit('frame_generation', '2x')
  setNotice(
    isNvidia
      ? 'Staged DLSS upscaling + FSR 2× Frame Generation. Click Save to write settings.ini.'
      : 'Staged FSR upscaling + FSR 2× Frame Generation. Click Save to write settings.ini.',
  )
}

/* ============================================================================
 * Named Actions
 * ============================================================================ */

async function runAction(name: string, triggerBtn?: HTMLButtonElement): Promise<void> {
  switch (name) {
    case 'dismiss-notice':
      setNotice()
      break
    case 'hero-play':
    case 'topbar-launch':
      if (process?.active) await stopProcess()
      else await launchProcess('play')
      break
    case 'stop-process':
      await stopProcess()
      break
    case 'rail-status':
      if (process?.active || process?.failed) selectTab('Console')
      else selectTab('Play')
      break
    case 'toggle-paths':
      pathsCollapsed = !pathsCollapsed
      pathsCollapseUserSet = true
      try {
        window.localStorage.setItem('larp.pathsCollapsed', pathsCollapsed ? '1' : '0')
      } catch {
        // Ignore storage errors
      }
      {
        const card = el('paths-card')
        if (card) {
          card.classList.toggle('collapsed', pathsCollapsed)
          const btn = card.querySelector<HTMLButtonElement>('[data-action="toggle-paths"]')
          if (btn) btn.setAttribute('aria-expanded', String(!pathsCollapsed))
          const mini = el('paths-summary-mini')
          const list = el('paths-list')
          if (mini) mini.hidden = !pathsCollapsed
          if (list) list.hidden = pathsCollapsed
        }
      }
      break
    case 'open-palette':
      setPaletteOpen(!paletteOpen)
      break
    case 'close-palette':
      setPaletteOpen(false)
      break
    case 'palette-reset': {
      const activePreset = detectActivePreset(config.theme)
      const custom = hasCustomTokenOverrides(config.theme)
      config.theme = custom ? buildThemeForPreset(activePreset) : buildThemeForPreset('obsidian')
      applyThemeToDocument(config.theme)
      drawPaletteDrawer()
      updatePaletteTrigger()
      await saveConfig()
      break
    }
    case 'palette-copy': {
      const css = formatCssTokensSnippet(config.theme)
      await navigator.clipboard.writeText(css)
      if (triggerBtn) {
        const prev = triggerBtn.innerHTML
        triggerBtn.innerHTML = `${icons.check}<span>Copied</span>`
        window.clearTimeout(copyFeedbackTimer)
        copyFeedbackTimer = window.setTimeout(() => {
          triggerBtn.innerHTML = prev
        }, 1600)
      }
      break
    }
    case 'clear-search': {
      search = ''
      const inp = el<HTMLInputElement>('setting-search')
      if (inp) {
        inp.value = ''
        inp.focus()
      }
      drawSettingsList()
      updateSettingsToolbarState()
      break
    }
    case 'apply-rtx30-fg':
      applyRtx30Preset()
      break
    case 'save-settings':
      await writeSettings()
      break
    case 'reload-settings':
      await refreshSettings(true)
      break
    case 'reset-settings':
      if (settingsBusy || starting) break
      config.launch = structuredClone(boot.defaultLaunch)
      edits = Object.fromEntries(
        [...definitions.values()].filter(def => !def.launchOnly).map(def => [def.key, 'default']),
      )
      renderPane()
      await saveConfig()
      await writeSettings()
      setNotice('Reset launch options and settings.ini to defaults.')
      break
    case 'refresh-runtimes':
      await refreshRuntimes()
      break
    case 'copy-runtime-dir': {
      const dir = larpRootDir()
      if (!dir) break
      await navigator.clipboard.writeText(dir)
      setNotice('Copied runtime directory path.')
      break
    }
    case 'toggle-autoscroll': {
      autoScroll = !autoScroll
      if (triggerBtn) triggerBtn.setAttribute('aria-pressed', String(autoScroll))
      if (autoScroll) {
        const output = el('log-console')
        if (output) output.scrollTop = output.scrollHeight
        const jump = el('jump-latest')
        if (jump) jump.hidden = true
      }
      break
    }
    case 'jump-latest': {
      autoScroll = true
      const toggleBtn = el('toggle-autoscroll')
      if (toggleBtn) toggleBtn.setAttribute('aria-pressed', 'true')
      const output = el('log-console')
      if (output) output.scrollTop = output.scrollHeight
      const jump = el('jump-latest')
      if (jump) jump.hidden = true
      break
    }
    case 'copy-logs': {
      const visible = filteredLogs()
      if (!visible.length) break
      await navigator.clipboard.writeText(visible.map(formatPlainLog).join(''))
      if (triggerBtn) {
        const prev = triggerBtn.innerHTML
        triggerBtn.innerHTML = `${icons.check}<span>Copied</span>`
        window.setTimeout(() => {
          triggerBtn.innerHTML = prev
        }, 1400)
      }
      break
    }
    case 'clear-logs':
      logLines = []
      updateConsoleFilterCounts()
      appendConsoleLines([], true)
      setNotice()
      break
    case 'open-logs':
      await invoke<void>('open_logs')
      break
  }
}

/* ============================================================================
 * Event Delegation & Keyboard Navigation
 * ============================================================================ */

function wireEvents(): void {
  app.addEventListener('click', async event => {
    const target = event.target as HTMLElement

    // Backdrop closes Palette Studio
    if (target.id === 'drawer-backdrop') {
      setPaletteOpen(false)
      return
    }

    // Spec strip click-to-jump into Settings category
    const specCell = target.closest<HTMLElement>('[data-jump-settings]')
    if (specCell) {
      settingsCategory = specCell.dataset.jumpSettings as SettingsCategory
      selectTab('Settings')
      return
    }

    const button = target.closest<HTMLButtonElement>('button')
    if (!button) return

    try {
      if (button.dataset.tab) {
        selectTab(button.dataset.tab as Tab)
      } else if (button.dataset.action) {
        await runAction(button.dataset.action, button)
      } else if (button.dataset.pick) {
        await pickPath(button.dataset.pick as keyof Paths | 'mfgUnlocker')
      } else if (button.dataset.clearPath) {
        await changePath(button.dataset.clearPath as keyof Paths | 'mfgUnlocker', '')
      } else if (button.dataset.process) {
        await launchProcess(button.dataset.process as ProcessKind)
      } else if (button.dataset.runtime) {
        await runRuntimeAction(button.dataset.runtime, button.dataset.package)
      } else if (button.dataset.openRuntimeFolder !== undefined) {
        await openRuntimeFolderDialog(button.dataset.openRuntimeFolder)
      } else if (button.dataset.category) {
        settingsCategory = button.dataset.category as SettingsCategory
        drawSettingsList()
        updateSettingsToolbarState()
      } else if (button.dataset.segKind && button.dataset.segKey && button.dataset.segValue !== undefined) {
        const kind = button.dataset.segKind
        const key = button.dataset.segKey
        const val = button.dataset.segValue
        if (kind === 'setting') setTitleSettingEdit(key, val)
        else setLaunchOptionValue(key as keyof LaunchOptions, val)
      } else if (button.dataset.revertKind && button.dataset.revertKey) {
        const kind = button.dataset.revertKind
        const key = button.dataset.revertKey
        if (kind === 'setting') {
          setTitleSettingEdit(key, 'default')
        } else if (key === 'mfgUnlocker') {
          await changePath('mfgUnlocker', '')
        } else {
          const defVal = boot.defaultLaunch[key as keyof LaunchOptions]
          setLaunchOptionValue(key as keyof LaunchOptions, defVal)
        }
      } else if (button.dataset.logFilter) {
        logFilter = button.dataset.logFilter as LogFilter
        for (const b of document.querySelectorAll<HTMLButtonElement>('[data-log-filter]')) {
          b.setAttribute('aria-pressed', String(b.dataset.logFilter === logFilter))
        }
        appendConsoleLines(logLines, true)
      } else if (button.dataset.preset) {
        const nextPreset = button.dataset.preset as PresetId
        config.theme = buildThemeForPreset(nextPreset)
        applyThemeToDocument(config.theme)
        drawPaletteDrawer()
        updatePaletteTrigger()
        await saveConfig()
      }
    } catch (error) {
      setNotice(error, true)
    }
  })

  app.addEventListener('change', event => {
    const target = event.target as HTMLInputElement | HTMLSelectElement
    if (target.dataset.path) {
      void changePath(target.dataset.path as keyof Paths | 'mfgUnlocker', target.value.trim())
    } else if (target.dataset.setting) {
      setTitleSettingEdit(target.dataset.setting, target.value)
    } else if (target.dataset.option) {
      handleLaunchInput(target, target.dataset.option as keyof LaunchOptions)
    } else if (target.dataset.swatchHex) {
      const token = target.dataset.swatchHex
      if (!isValidHex(target.value)) {
        const resolved = resolveEffectiveTokens(config.theme)
        target.value = resolved[token]
        target.removeAttribute('aria-invalid')
      }
    }
  })

  app.addEventListener('input', event => {
    const target = event.target as HTMLInputElement

    if (target.id === 'setting-search') {
      if (!search.trim()) advancedOpen = !!el<HTMLDetailsElement>('advanced-disclosure')?.open
      search = target.value
      drawSettingsList()
      updateSettingsToolbarState()
    } else if (target.dataset.slider) {
      const key = target.dataset.slider
      const idx = Number.parseInt(target.value, 10)
      if (key === 'upscaler_sharpening') {
        const steps = ['default', '0.1', '0.2', '0.3', '0.4', '0.5', '0.6', '0.7', '0.8', '0.9', '1']
        setTitleSettingEdit(key, steps[idx] ?? 'default')
      } else if (key === 'gamma') {
        setTitleSettingEdit(key, String(idx))
      }
    } else if (target.dataset.swatchPicker) {
      const key = target.dataset.swatchPicker
      const isCore = CORE_TOKEN_KEYS.includes(key as (typeof CORE_TOKEN_KEYS)[number])
      applyTokenColorChange(key, target.value, isCore)
    } else if (target.dataset.swatchHex) {
      const key = target.dataset.swatchHex
      if (isValidHex(target.value)) {
        const isCore = CORE_TOKEN_KEYS.includes(key as (typeof CORE_TOKEN_KEYS)[number])
        applyTokenColorChange(key, target.value, isCore)
      } else {
        target.setAttribute('aria-invalid', 'true')
      }
    }
  })

  app.addEventListener(
    'toggle',
    event => {
      const target = event.target as HTMLElement
      if (target.id === 'palette-tokens-disclosure') {
        tokensOpen = (target as HTMLDetailsElement).open
      } else if (target.id === 'advanced-disclosure') {
        advancedOpen = (target as HTMLDetailsElement).open
      }
    },
    true,
  )

  document.addEventListener('keydown', event => {
    if (event.key === 'Escape' && paletteOpen) {
      event.preventDefault()
      setPaletteOpen(false)
      return
    }

    // Ctrl+K focuses search when on Settings
    if ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === 'k') {
      event.preventDefault()
      if (tab !== 'Settings') selectTab('Settings')
      el<HTMLInputElement>('setting-search')?.focus()
      return
    }

    // Ctrl+S saves settings when dirty
    if ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === 's' && tab === 'Settings' && pendingCount() > 0) {
      event.preventDefault()
      void writeSettings()
      return
    }

    // Keyboard tablist navigation
    if (!(event.target instanceof HTMLElement) || !event.target.closest('[role="tablist"]')) return
    const tabIds = TABS.map(t => t.id)
    const index = tabIds.indexOf(tab)
    switch (event.key) {
      case 'ArrowUp':
      case 'ArrowLeft':
        selectTab(tabIds[(index + tabIds.length - 1) % tabIds.length], true)
        break
      case 'ArrowDown':
      case 'ArrowRight':
        selectTab(tabIds[(index + 1) % tabIds.length], true)
        break
      case 'Home':
        selectTab(tabIds[0], true)
        break
      case 'End':
        selectTab(tabIds[tabIds.length - 1], true)
        break
      default:
        return
    }
    event.preventDefault()
  })

  window.addEventListener('focus', () => {
    void refreshSettings()
  })

  // Periodic settings.ini sync (for live in-game F10 changes)
  window.setInterval(() => {
    if (!document.hidden && (tab === 'Settings' || tab === 'Play')) {
      void refreshSettings()
    }
  }, 2500)

  // Live 1s tick for elapsed timer while running or preparing shaders
  window.setInterval(() => {
    if (!process?.active || !telemetry.startedAt) return
    updateTopbarLiveChip()
    updateHeroLiveReadout()
    updateShaderDrawer()
    // Keep rail status elapsed counter ticking smoothly
    const statusText = el('rail-status-text')
    if (statusText && process.kind === 'play') {
      statusText.textContent = `Running · ${formatDuration(Date.now() - telemetry.startedAt)}`
    }
  }, 1000)
}

/* ============================================================================
 * Shell Bootstrap
 * ============================================================================ */

function mountShell(): void {
  app.innerHTML = `
    <div class="shell">
      <aside class="rail" aria-label="Launcher navigation">
        <div class="rail-brand">
          <span class="brand-icon">${icons.brand}</span>
          <div class="brand-text">
            <span class="brand-name">LARP</span>
            <span class="brand-tag">Launcher</span>
          </div>
        </div>
        <nav class="rail-nav" role="tablist" aria-orientation="vertical" aria-label="Primary views">
          ${TABS.map(
            item => `
            <button type="button" class="nav-item" id="tab-${item.id}" role="tab"
              data-tab="${item.id}" aria-controls="pane" aria-selected="${item.id === tab}">
              ${item.icon}
              <span class="nav-label">${item.label}</span>
              <span class="nav-meta">
                ${item.id === 'Settings' ? '<span class="nav-pill accent" id="nav-badge-settings" hidden>0</span>' : ''}
                ${item.id === 'Runtimes' ? '<span class="nav-pill" id="nav-badge-runtimes" hidden>0</span>' : ''}
                ${item.id === 'Console' ? '<span class="dot live" id="nav-dot-console" hidden></span>' : ''}
              </span>
            </button>`,
          ).join('')}
        </nav>
        <div class="rail-footer">
          <button type="button" class="rail-status-btn" data-action="rail-status" title="Inspect current status">
            <span class="dot" id="rail-status-dot"></span>
            <span class="rail-status-text" id="rail-status-text">Initializing…</span>
          </button>
          <div class="rail-version">
            <span>TAURI v2</span>
            <span>MONOCHROME</span>
          </div>
        </div>
      </aside>

      <div class="workspace">
        <header class="topbar">
          <div class="topbar-left">
            <h1 class="topbar-title" id="topbar-title">Play</h1>
            <span class="topbar-meta" id="topbar-meta"></span>
          </div>
          <div class="topbar-right">
            <button type="button" class="live-chip" id="topbar-live-chip" data-action="rail-status" hidden>
              <span class="dot live"></span>
              <span class="live-chip-label" id="topbar-live-label"></span>
            </button>
            <button type="button" class="palette-trigger" id="palette-trigger"
              data-action="open-palette" aria-haspopup="dialog" aria-expanded="false" aria-controls="palette-drawer">
              <span class="swatch-trio" id="palette-trigger-swatches" aria-hidden="true"></span>
              <span id="palette-trigger-name">Obsidian</span>
            </button>
            <button type="button" class="btn primary sm" id="topbar-launch" data-action="topbar-launch" hidden>
              ${icons.play}<span>Play</span>
            </button>
          </div>
        </header>

        <main class="canvas" id="canvas">
          <div class="canvas-inner">
            <div class="notice" id="notice" role="status" hidden></div>
            <div id="pane" role="tabpanel"></div>
          </div>
        </main>
      </div>
    </div>

    <div class="drawer-backdrop" id="drawer-backdrop"></div>
    <aside class="palette-drawer" id="palette-drawer" role="dialog" aria-label="Palette Studio" aria-hidden="true">
      <div class="drawer-head">
        <span class="drawer-head-title">${icons.palette}<span>Palette Studio</span></span>
        <button type="button" class="btn sm icon-only ghost" data-action="close-palette" aria-label="Close Palette Studio">${icons.close}</button>
      </div>
      <div class="drawer-body" id="palette-drawer-body"></div>
      <div class="drawer-foot">
        <button type="button" class="btn sm" id="palette-reset-btn" data-action="palette-reset">Reset</button>
        <button type="button" class="btn sm primary" data-action="palette-copy">${icons.copy}<span>Copy CSS Tokens</span></button>
      </div>
    </aside>`
}

async function main(): Promise<void> {
  mountShell()
  boot = await invoke<Bootstrap>('bootstrap')
  config = boot.config
  definitions = new Map(boot.definitions.map(def => [def.key, def]))

  await Promise.all([
    listen<ProcessStatus>('process-status', ({ payload }) => {
      const wasActive = !!process?.active
      process = payload
      if (process.active && !wasActive) {
        resetLiveMetrics(process.kind)
      }
      if (!process.active) {
        stopping = false
        telemetry.startedAt = null
        setNotice(process.message, process.failed)
        if (process.kind === 'play') void refreshSettings()
      }
      updateChrome()
    }),
    listen<LogLine[]>('process-log', ({ payload }) => {
      const ts = formatTimestamp()
      const currentKind = process?.kind
      const stamped: StoredLogLine[] = payload.map(line => {
        ingestLogMetrics(line)
        const looksShader =
          currentKind === 'shaders' ||
          /^(?:PROGRESS |programs\s+\d+|containers\s+\d+|DXIL\s+|replaced\s+\d+)/i.test(line.text.trim())
        return {
          ...line,
          category: looksShader ? 'shaders' : 'game',
          timestamp: ts,
        }
      })
      logLines.push(...stamped)
      if (logLines.length > MAX_LOG_LINES) {
        logLines.splice(0, logLines.length - MAX_LOG_LINES)
      }
      updateConsoleFilterCounts()
      if (tab === 'Console') appendConsoleLines(stamped)
    }),
    listen<RuntimeProgress>('runtime-progress', ({ payload }) => {
      runtimeProgress = payload
      if (tab === 'Runtimes') drawRuntimeProgress()
    }),
  ])

  applyThemeToDocument(config.theme)
  wireEvents()
  renderPane()

  if (boot.notice) {
    setNotice(boot.notice + '\n' + boot.configPath, true)
  }

  void refreshReady()
  void refreshSettings()
  if (config.paths.larpExe) {
    void refreshRuntimes(false)
  }

  void invoke<Hardware>('hardware_info')
    .then(result => {
      hardware = result
      if (tab === 'Play') {
        updateSpecStrip()
        const envLine = el('env-hw-line')
        if (envLine) envLine.textContent = `${hardware.os} · ${hardware.logicalCores} logical cores`
      }
      const meta = el('topbar-meta')
      if (meta && tab === 'Play') meta.textContent = getTopbarSubtitle()
    })
    .catch(error => setNotice(error, true))
}

void main().catch(error => setNotice(error, true))
