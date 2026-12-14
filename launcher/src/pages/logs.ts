import { backendText } from '../backend-text'
import { icons, launchFields } from '../controls'
import { flashCopied, setNotice } from '../feedback'
import { getLanguage, t } from '../i18n'
import { el, isBulkSetupFix, settingValue, tx } from '../render'
import { state, type NoticeAction } from '../state'
import { type ProcessStatus, type StoredLogLine } from '../types'
import { renderChoices, renderSwitch } from '../ui'
import { type Page } from '../views'

const MAX_LOG_LINES = 8000

function refineFailureNotice({ kind, message: raw, startupError, total }: ProcessStatus): { text: string; actions: NoticeAction[] } {
  // Keep native crash details in the console. Only the current child's diagnosis
  // can offer a startup action, never an HRESULT quoted in another message.
  const logs = { label: 'Open Logs Folder', action: 'open-logs' }
  if (startupError === 'agility') {
    return {
      text: 'Direct3D 12 failed to start (0x887E0003). Check the Agility SDK and install or repair it if needed.',
      actions: [{ label: 'Open Runtimes', action: 'notice-open-runtimes', primary: true }, logs],
    }
  }
  if (startupError === 'enhancedBarriers') {
    return {
      text: 'VODKA requires Direct3D 12 enhanced barriers, which are unavailable on the selected GPU (0x887A0004).',
      actions: [{ ...logs, primary: true }],
    }
  }
  if (startupError && typeof startupError === 'object' && 'd3d12' in startupError) {
    const code = '0x' + startupError.d3d12.toString(16).toUpperCase().padStart(8, '0')
    return {
      text: t('VODKA could not initialize Direct3D 12 ({0}). See launcher.log for details.', code),
      actions: [{ ...logs, primary: true }],
    }
  }
  if (startupError === 'gameBuild') {
    return {
      text: 'Unsupported game build. Choose a folder with an unmodified game_scarlett_master.exe from a supported build.',
      actions: [{ label: 'Choose Folder', action: 'notice-pick-game', primary: true }, logs],
    }
  }
  if (kind === 'shaders' && raw === 'Shader preparation incomplete') {
    // An empty scan can be retried with another game folder. Skipped shaders
    // or rejected pipelines alone do not implicate the folder.
    return {
      text: raw,
      actions: total === 0 ? [{ label: 'Choose Folder', action: 'notice-pick-game', primary: true }, logs] : [logs],
    }
  }
  // Refine the backend's diagnosis, never a code embedded in a panic or quoted game output.
  // In particular, 0xC0000409 alone says nothing about VRAM (#216).
  const isPagefileOom = /^Windows ran out of virtual memory \/ pagefile/i.test(raw)
  const gpuCode = /^GPU (?:failure|Driver Reset \/ Device Removed) \(0x(887a000[567])\)/i.exec(raw)?.[1]
  const isVramOom = /^Out of VRAM\b/i.test(raw)
  if (/internal VODKA error|0xc0000409/i.test(raw) && !isVramOom) {
    return { text: raw, actions: [logs] }
  }
  if (gpuCode) {
    // Only the canonical Play diagnosis carries a separate removal reason.
    // Neither a hang nor a reset establishes memory pressure.
    const reason = kind === 'play'
      ? /^GPU failure \(0x887A0005\)\. (DXGI_ERROR_DEVICE_HUNG \(0x887A0006\)|DXGI_ERROR_DEVICE_RESET \(0x887A0007\))\.$/.exec(raw)?.[1]
      : undefined
    const details = kind === 'play' && !state.config.launch.gpuCrashDiagnostics
      ? launchFields.find(field => field.key === 'gpuCrashDiagnostics') : undefined
    let text = t('GPU failure (0x{0})', gpuCode.toUpperCase())
    if (reason) text += ' · ' + reason
    if (details) text += '. ' + [t('Settings'), t('Advanced'), t(details.label)].join(' → ') + '. ' + t(details.description)
    return { text, actions: [{ ...logs, primary: true }] }
  }
  const missingFixes = state.setupChecks.filter(isBulkSetupFix)
  const warnings = state.setupChecks.filter(c => (c.status === 'bad' || c.status === 'warn') && !c.fix)

  const actions: NoticeAction[] = []
  if (missingFixes.length > 0) {
    actions.push({ label: t('Apply missing fixes ({0})', missingFixes.length), action: 'setup-apply-all', primary: true })
    actions.push({ label: t('Open PC Setup'), action: 'notice-open-setup' })
  }

  if (isPagefileOom) {
    const pf = state.setupChecks.find(c => c.id === 'pagefile')
    if (pf?.fix) {
      return {
        text: t('Windows ran out of virtual memory (os error 1455). {0} Click below to set your pagefile to System Managed, then restart Windows.', backendText(pf.detail)),
        actions: [
          { label: 'Set Pagefile to System Managed', action: 'setup-pagefile', primary: true },
          { label: 'Open PC Setup', action: 'notice-open-setup' },
          { label: 'Open Logs Folder', action: 'open-logs' },
        ],
      }
    }
    const detail = pf?.status === 'warn'
      ? backendText(pf.detail)
      : t('Free up 20+ GB on your Windows drive (or add a pagefile on another SSD) and close browsers/heavy apps.')
    return {
      text: t('Windows ran out of virtual memory (os error 1455). Commit limit was exhausted. {0}', detail),
      actions: [
        { label: 'Open PC Setup', action: 'notice-open-setup' },
        { label: 'Open Logs Folder', action: 'open-logs' },
      ],
    }
  }

  if (isVramOom) {
    const prefix = t('Out of video memory')

    if (missingFixes.length > 0) {
      const names = missingFixes.map(c => t(c.title)).join(', ')
      return {
        text: t('{0}. Review these items in PC Setup and try again: {1}.', prefix, names),
        actions: [...actions, { label: t('Open Logs Folder'), action: 'open-logs' }],
      }
    }

    // All PC Setup fixes are already applied — only suggest settings not yet lowered.
    const tips: string[] = []
    const tex = String(settingValue('texture_detail') ?? 'default').toLowerCase()
    if (tex === 'default' || tex === 'full' || tex === '0') tips.push(t('lower Texture Detail (-1 or -2)'))
    const fg = String(settingValue('frame_generation') ?? 'off').toLowerCase()
    if (fg !== 'off' && fg !== 'default' && fg !== '0') tips.push(t('try Frame Generation Off'))
    const mode = String(settingValue('upscaler_mode') ?? '').toLowerCase()
    if (mode === 'native' || mode === 'ultra quality' || mode === 'quality') {
      tips.push(t('lower Upscaler Mode to Balanced or Performance'))
    }
    if (state.config.launch.console === 'series-x') {
      tips.push(t('try Series S profile to cut VRAM usage'))
    }
    if (warnings.length > 0) {
      tips.push(t('check {0} in PC Setup', warnings.map(w => t(w.title)).join(', ')))
    }
    tips.push(t('close browsers and overlays (Discord, GeForce Experience, RivaTuner)'))

    const nextStep = tips.length > 0 ? t('To reduce GPU memory pressure: {0}.', tips.join('; ')) : ''
    return {
      text: t('{0}. {1} If this continues, share your logs.', prefix, nextStep),
      actions: [
        { label: t('Open Graphics Settings'), action: 'notice-open-graphics', primary: true },
        { label: t('Open Logs Folder'), action: 'open-logs' },
      ],
    }
  }

  actions.push({ label: t('Open Logs Folder'), action: 'open-logs' })
  return { text: raw, actions }
}

function filteredLogs(): StoredLogLine[] {
  if (state.logFilter === 'all') return state.logLines
  return state.logLines.filter(line => line.category === state.logFilter)
}

function logFilterCounts(): { all: number; game: number; shaders: number } {
  let game = 0
  let shaders = 0
  for (const line of state.logLines) {
    if (line.category === 'shaders') shaders++
    else game++
  }
  return { all: state.logLines.length, game, shaders }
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
  if (state.tab === 'Logs') {
    const meta = el('topbar-meta')
    if (meta) meta.textContent = logSubtitle()
  }
}

function renderConsole(): string {
  const counts = logFilterCounts()
  return `
    <div class="console-shell">
      <div class="console-toolbar">
        ${renderChoices('log-filter', 'console', 'Console output filter', state.logFilter, [
          { value: 'all', label: 'All', count: counts.all },
          { value: 'game', label: 'Game', count: counts.game },
          { value: 'shaders', label: 'Shaders', count: counts.shaders },
        ])}
        <div class="console-actions">
          <label class="console-autoscroll">
            ${tx('Auto-scroll')}
            ${renderSwitch('autoscroll', 'console', 'Auto-scroll', state.autoScroll)}
          </label>
          <button type="button" class="btn sm" id="copy-logs-btn" data-action="copy-logs">${icons.copy}<span>${tx('Copy')}</span></button>
          <button type="button" class="btn sm" data-action="clear-logs">${tx('Clear')}</button>
          <button type="button" class="btn sm" data-action="open-logs">${icons.folder}<span>${tx('Open Logs Folder')}</span></button>
        </div>
      </div>
      <div class="console-surface">
        <div class="console-output" id="log-console" role="log" aria-label="${tx('Process output')}" tabindex="0"></div>
        <button type="button" class="btn sm primary jump-latest" id="jump-latest" data-action="jump-latest" hidden>${tx('Jump to latest')}</button>
      </div>
    </div>`
}

function appendConsoleLines(lines: StoredLogLine[], reset = false): void {
  const output = el('log-console')
  if (!output) return

  const matching = state.logFilter === 'all' ? lines : lines.filter(l => l.category === state.logFilter)

  if (reset) {
    output.replaceChildren()
    if (!matching.length) {
      output.innerHTML = `<div class="console-empty">${tx('No logs yet. Start the game or prepare shaders.')}</div>`
      return
    }
  } else {
    if (!matching.length) return
    const empty = output.querySelector('.console-empty')
    if (empty) empty.remove()
  }

  const fragment = document.createDocumentFragment()
  for (const line of matching) fragment.append(createLogRowElement(line))
  output.append(fragment)

  while (output.childElementCount > MAX_LOG_LINES) {
    output.firstElementChild?.remove()
  }

  if (state.autoScroll) {
    output.scrollTop = output.scrollHeight
    const jump = el('jump-latest')
    if (jump) jump.hidden = true
  }
}

function setAutoScroll(enabled: boolean): void {
  state.autoScroll = enabled
  const toggle = el<HTMLInputElement>('autoscroll-console')
  if (toggle) toggle.checked = enabled
  if (enabled) {
    const output = el('log-console')
    if (output) output.scrollTop = output.scrollHeight
    const jump = el('jump-latest')
    if (jump) jump.hidden = true
  }
}

function wireConsoleScroll(): void {
  const output = el('log-console')
  if (!output) return
  output.addEventListener('scroll', () => {
    const atBottom = output.scrollHeight - output.scrollTop - output.clientHeight < 36
    const jump = el('jump-latest')
    if (!atBottom && state.autoScroll) {
      setAutoScroll(false)
      if (jump) jump.hidden = false
    } else if (atBottom && !state.autoScroll) {
      if (jump) jump.hidden = true
    }
  })
}

function mountLogs(): void {
  appendConsoleLines(state.logLines, true)
  wireConsoleScroll()
}

const logsPage: Page = {
  render: renderConsole, mounted: mountLogs,
}

async function runLogAction(name: string, triggerBtn?: HTMLButtonElement): Promise<void> {
  switch (name) {
    case 'jump-latest': {
      setAutoScroll(true)
      el('log-console')?.focus()
      break
    }
    case 'copy-logs': {
      const visible = filteredLogs()
      if (!visible.length) break
      await navigator.clipboard.writeText(visible.map(formatPlainLog).join(''))
      if (triggerBtn) flashCopied(triggerBtn, 1400)
      break
    }
    case 'clear-logs':
      state.logLines = []
      updateConsoleFilterCounts()
      appendConsoleLines([], true)
      setNotice()
      break
  }
}

function logSubtitle(): string {
  return t('{0} lines captured', state.logLines.length.toLocaleString(getLanguage()))
}

export {
  MAX_LOG_LINES,
  appendConsoleLines,
  logSubtitle,
  logsPage,
  refineFailureNotice,
  runLogAction,
  setAutoScroll,
  updateConsoleFilterCounts,
}
