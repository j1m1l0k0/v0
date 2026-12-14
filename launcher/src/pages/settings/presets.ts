import { icons } from '../../controls'
import { t } from '../../i18n'
import { flushSettingWrites, saveConfig } from '../../persistence'
import { dlssFgStackState, getFieldDimState, isBusyProcess, isNvidiaGpu, settingValue, tx } from '../../render'
import { vendor } from '../../runtimePlan'
import { state } from '../../state'
import { esc } from '../../ui'
import { views } from '../../views'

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
  views.refreshSettingsViewPreservingFocus()
}

export { applyBestPreset, renderDlssRuntimeCallouts, renderUpscalingCallout }
