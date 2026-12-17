import {
  cancelXboxSignIn, deleteXboxProfile, saveXboxProfile, signInXbox, signOutXbox, xboxStatus,
} from '../../api/xbox'
import { backendText } from '../../backend-text'
import { confirmAction } from '../../confirm'
import { icons } from '../../controls'
import { flashCopied, setNotice } from '../../feedback'
import { t } from '../../i18n'
import { saveConfig } from '../../persistence'
import { el, tx } from '../../render'
import { state } from '../../state'
import type { XboxConfig, XboxStatus } from '../../types'
import { esc } from '../../ui'
import { views } from '../../views'

const XBOX_POLL_MS = 2000

function xboxConfig(): XboxConfig {
  state.config.xbox ??= { mode: 'local', gamertag: '', xuid: '', profileId: '', clientId: '' }
  return state.config.xbox
}

function xboxSessionLabel(status: XboxStatus | undefined): string {
  switch (status?.session) {
    case 'signingIn': return t('Waiting for sign-in…')
    case 'signedInOnline': return t('Signed in · Online')
    case 'signedInOffline': return t('Signed in · Offline')
    default: return t('Signed out')
  }
}

function xboxDot(status: XboxStatus | undefined): string {
  if (status?.error) return 'warn'
  switch (status?.session) {
    case 'signingIn': return 'live'
    case 'signedInOnline': return 'ok'
    default: return 'hollow'
  }
}

function xboxValue(value: string | undefined, fallback: string): string {
  return value?.trim() || fallback
}

function renderXboxSection(): string {
  const config = xboxConfig()
  const status = state.xboxStatus
  const session = status?.session ?? 'signedOut'
  const signingIn = session === 'signingIn'
  const signedIn = session === 'signedInOffline' || session === 'signedInOnline'
  const microsoft = config.mode === 'microsoft'
  const busy = state.xboxBusy
  const error = state.xboxError ?? status?.error
  const profileId = status?.profileId?.trim() || config.profileId.trim()
  const canSignIn = microsoft && !!config.clientId.trim()
  const canSignOut = signedIn && (microsoft || !!status?.online)
  const userCode = status?.userCode ?? ''
  const verificationUri = status?.verificationUri ?? ''
  const facts: [string, string][] = [
    [t('Gamertag'), xboxValue(status?.gamertag ?? config.gamertag, t('Player (default)'))],
    [t('XUID'), xboxValue(status?.xuid ?? config.xuid, t('Derived from gamertag'))],
    [t('Profile ID'), xboxValue(profileId, t('Not saved'))],
  ]

  const deviceCode = signingIn ? `
    <div class="xbox-device" id="xbox-device-code" role="status">
      <p class="xbox-device-title">${tx('Enter this code in your browser to sign in:')}</p>
      <div class="xbox-code-row">
        <code class="xbox-user-code" id="xbox-user-code">${esc(userCode)}</code>
        <button type="button" class="btn sm" data-action="xbox-copy-code" data-copy="${esc(userCode)}"${userCode ? '' : ' disabled'}>
          ${icons.copy}<span>${tx('Copy code')}</span>
        </button>
      </div>
      <div class="xbox-code-row">
        <code class="xbox-verify-uri" dir="ltr">${esc(verificationUri)}</code>
        <button type="button" class="btn sm" data-action="xbox-copy-uri" data-copy="${esc(verificationUri)}"${verificationUri ? '' : ' disabled'}>
          ${icons.copy}<span>${tx('Copy link')}</span>
        </button>
      </div>
      <div class="progress-track indeterminate xbox-progress" aria-hidden="true"><div class="progress-fill"></div></div>
      <p class="xbox-hint">${tx('Waiting for you to finish signing in in your browser…')}</p>
    </div>` : ''

  const actions = `
    <div class="xbox-actions" role="group" aria-label="${tx('Account actions')}">
      <button type="button" class="btn sm primary" data-action="xbox-save"${busy ? ' disabled' : ''}>${tx('Save')}</button>
      <button type="button" class="btn sm" data-action="xbox-delete"${busy || !profileId ? ' disabled' : ''}>${tx('Delete profile')}</button>
      ${signingIn
        ? `<button type="button" class="btn sm" data-action="xbox-cancel"${busy ? ' disabled' : ''}>${tx('Cancel')}</button>`
        : signedIn
          ? (canSignOut ? `<button type="button" class="btn sm" data-action="xbox-sign-out"${busy ? ' disabled' : ''}>${tx('Sign out')}</button>` : '')
          : microsoft
            ? `<button type="button" class="btn sm" data-action="xbox-sign-in"${busy || !canSignIn ? ' disabled' : ''}${canSignIn ? '' : ` title="${tx('Enter your Azure client ID first.')}"`}>${tx('Sign in')}</button>`
            : ''}
      <button type="button" class="btn sm icon-only ghost" data-action="xbox-refresh" title="${tx('Refresh')}" aria-label="${tx('Refresh')}"${busy ? ' disabled' : ''}>${icons.refresh}</button>
    </div>`

  return `
    <div class="adv-section xbox-section" id="xbox-section">
      <h3 class="adv-section-title">${tx('Account / Xbox Profile')}</h3>
      <div class="flat-rows">
        <div class="setting-row" data-row-key="xboxMode">
          <div class="setting-info">
            <label class="setting-label" for="xbox-mode">${tx('Authentication')}</label>
            <p class="setting-desc">${tx('Local profiles play offline. Microsoft sign-in uses your own Azure app registration.')}</p>
          </div>
          <div class="setting-control-cell wide">
            <div class="select-wrap">
              <select id="xbox-mode" class="select-native" data-xbox-field="mode">
                <option value="local"${microsoft ? '' : ' selected'}>${tx('Local profile')}</option>
                <option value="microsoft"${microsoft ? ' selected' : ''}>${tx('Microsoft account')}</option>
              </select>
              <span class="select-chevron">${icons.chevron}</span>
            </div>
          </div>
        </div>
        <div class="setting-row" data-row-key="xboxGamertag">
          <div class="setting-info">
            <label class="setting-label" for="xbox-gamertag">${tx('Gamertag')}</label>
            <p class="setting-desc">${tx('1–15 letters, digits or single spaces, starting with a letter.')}</p>
          </div>
          <div class="setting-control-cell wide">
            <input id="xbox-gamertag" class="input" type="text" maxlength="15" autocomplete="off" spellcheck="false"
              data-xbox-field="gamertag" value="${esc(config.gamertag)}" placeholder="${tx('Player')}">
          </div>
        </div>
        <div class="setting-row" data-row-key="xboxXuid">
          <div class="setting-info">
            <label class="setting-label" for="xbox-xuid">${tx('XUID')}</label>
            <p class="setting-desc">${tx('Leave empty to derive it from the gamertag.')}</p>
          </div>
          <div class="setting-control-cell wide">
            <input id="xbox-xuid" class="input" type="text" autocomplete="off" spellcheck="false" dir="ltr"
              data-xbox-field="xuid" value="${esc(config.xuid)}" placeholder="${tx('Derived from gamertag')}">
          </div>
        </div>
        ${microsoft ? `<div class="setting-row" data-row-key="xboxClientId">
          <div class="setting-info">
            <label class="setting-label" for="xbox-client-id">${tx('Azure client ID')}</label>
            <p class="setting-desc">${tx('Use your own Azure app registration: a public client with Xbox Live scopes. No secret is needed or stored here.')}</p>
          </div>
          <div class="setting-control-cell wide">
            <input id="xbox-client-id" class="input" type="text" autocomplete="off" spellcheck="false" dir="ltr"
              data-xbox-field="clientId" value="${esc(config.clientId)}" placeholder="${tx('Application (client) ID')}">
          </div>
        </div>` : ''}
      </div>

      <div class="xbox-card" role="group" aria-labelledby="xbox-active-heading">
        <div class="xbox-card-head">
          <span class="dot ${xboxDot(status)}" id="xbox-status-dot"></span>
          <strong id="xbox-active-heading">${tx('Active profile')}</strong>
          <span class="xbox-session" id="xbox-session">${esc(xboxSessionLabel(status))}</span>
          <span class="xbox-online" id="xbox-online">${status?.online ? tx('Online') : tx('Offline')}</span>
        </div>
        <dl class="xbox-facts">
          ${facts.map(([label, value]) => `<div><dt>${esc(label)}</dt><dd>${esc(value)}</dd></div>`).join('')}
        </dl>
        ${deviceCode}
        ${error ? `<p class="xbox-error" role="alert">${esc(backendText(error))}</p>` : ''}
        ${actions}
      </div>
    </div>`
}

function redrawXbox(): void {
  if (state.tab !== 'Settings') return
  views.drawSettingsTabContent()
}

function startXboxPoll(): void {
  if (state.xboxPoll !== undefined) return
  state.xboxPoll = window.setInterval(() => { void refreshXboxStatus() }, XBOX_POLL_MS)
}

function stopXboxPoll(): void {
  if (state.xboxPoll === undefined) return
  window.clearInterval(state.xboxPoll)
  state.xboxPoll = undefined
}

function applyXboxStatus(status: XboxStatus): void {
  state.xboxStatus = status
  state.xboxError = status.error
  if (status.session === 'signingIn') startXboxPoll()
  else stopXboxPoll()
  redrawXbox()
}

async function refreshXboxStatus(): Promise<void> {
  if (state.xboxLoading) return
  const request = ++state.xboxRequest
  state.xboxLoading = true
  try {
    const status = await xboxStatus()
    if (request === state.xboxRequest) applyXboxStatus(status)
  } catch (error) {
    if (request !== state.xboxRequest) return
    state.xboxError = String(error)
    stopXboxPoll()
    redrawXbox()
  } finally {
    state.xboxLoading = false
  }
}

// Load once when the Account section is first shown; explicit actions retry.
function autoLoadXboxStatus(): void {
  if (state.settingsTab !== 'game' || state.xboxBusy || state.xboxStatus || state.xboxError || state.xboxLoading) return
  void refreshXboxStatus()
}

function syncXboxInputs(): void {
  const config = xboxConfig()
  const mode = el<HTMLSelectElement>('xbox-mode')
  if (mode) config.mode = mode.value === 'microsoft' ? 'microsoft' : 'local'
  for (const [field, id] of [
    ['gamertag', 'xbox-gamertag'],
    ['xuid', 'xbox-xuid'],
    ['clientId', 'xbox-client-id'],
  ] as const) {
    const input = el<HTMLInputElement>(id)
    if (input) config[field] = input.value
  }
}

function updateXboxField(field: keyof XboxConfig, value: string): void {
  const config = xboxConfig()
  if (field === 'mode') config.mode = value === 'microsoft' ? 'microsoft' : 'local'
  else config[field] = value
  void saveConfig(t('Xbox profile')).catch(() => undefined)
  if (field === 'mode') redrawXbox()
}

async function withXboxBusy(work: () => Promise<void>): Promise<void> {
  if (state.xboxBusy) return
  state.xboxBusy = true
  // Discard a status read that started before this command so its older
  // answer cannot overwrite the command's result.
  state.xboxRequest++
  state.xboxError = undefined
  redrawXbox()
  try {
    await work()
  } catch (error) {
    state.xboxError = String(error)
    setNotice(error, true)
  } finally {
    state.xboxBusy = false
    redrawXbox()
  }
}

async function saveXbox(): Promise<void> {
  syncXboxInputs()
  await withXboxBusy(async () => {
    const config = xboxConfig()
    const profile: XboxConfig = { ...config, profileId: state.xboxStatus?.profileId?.trim() || config.profileId.trim() }
    const next = await saveXboxProfile(profile)
    if (next) applyXboxStatus(next)
    else await refreshXboxStatus()
    if (state.xboxError) {
      setNotice(state.xboxError, true)
      return
    }
    if (state.xboxStatus?.profileId) config.profileId = state.xboxStatus.profileId
    setNotice(t('Xbox profile saved.'))
  })
}

async function deleteXbox(): Promise<void> {
  const config = xboxConfig()
  const profileId = state.xboxStatus?.profileId?.trim() || config.profileId.trim()
  if (!profileId) return
  if (!await confirmAction(
    t('Delete Xbox profile?'),
    `<p>${tx('The runtime falls back to the default profile. Existing saves are kept.')}</p>`,
    t('Delete profile'),
  )) return
  await withXboxBusy(async () => {
    const next = await deleteXboxProfile(profileId)
    if (next) applyXboxStatus(next)
    else await refreshXboxStatus()
    if (state.xboxError) {
      setNotice(state.xboxError, true)
      return
    }
    // The backend clears the active identity; mirror it so a later save does
    // not recreate the deleted profile.
    Object.assign(config, { gamertag: '', xuid: '', profileId: '' })
    setNotice(t('Xbox profile deleted.'))
  })
}

async function startXboxSignIn(): Promise<void> {
  syncXboxInputs()
  await withXboxBusy(async () => {
    await saveConfig(t('Xbox sign-in'))
    const next = await signInXbox()
    applyXboxStatus(next)
    if (next.error) setNotice(next.error, true)
  })
}

async function cancelXbox(): Promise<void> {
  await withXboxBusy(async () => {
    const next = await cancelXboxSignIn()
    if (next) applyXboxStatus(next)
    else await refreshXboxStatus()
    if (state.xboxError) {
      setNotice(state.xboxError, true)
      return
    }
    setNotice(t('Sign-in cancelled.'))
  })
}

async function signOutXboxAccount(): Promise<void> {
  await withXboxBusy(async () => {
    const next = await signOutXbox()
    if (next) applyXboxStatus(next)
    else await refreshXboxStatus()
    if (state.xboxError) {
      setNotice(state.xboxError, true)
      return
    }
    setNotice(t('Signed out of Xbox.'))
  })
}

async function runXboxAction(name: string, trigger?: HTMLButtonElement): Promise<void> {
  switch (name) {
    case 'xbox-copy-code':
    case 'xbox-copy-uri':
      if (trigger?.dataset.copy && navigator.clipboard) {
        await navigator.clipboard.writeText(trigger.dataset.copy)
        flashCopied(trigger, 1600)
      }
      break
    case 'xbox-refresh':
      await refreshXboxStatus()
      break
    case 'xbox-save':
      await saveXbox()
      break
    case 'xbox-delete':
      await deleteXbox()
      break
    case 'xbox-sign-in':
      await startXboxSignIn()
      break
    case 'xbox-cancel':
      await cancelXbox()
      break
    case 'xbox-sign-out':
      await signOutXboxAccount()
      break
  }
}

export {
  applyXboxStatus,
  autoLoadXboxStatus,
  refreshXboxStatus,
  renderXboxSection,
  runXboxAction,
  updateXboxField,
  xboxConfig,
}
