import { backendText } from '../backend-text'
import { icons } from '../controls'
import { t } from '../i18n'
import { tx } from '../render'
import { state } from '../state'
import { esc } from '../ui'

function renderFirstRunSetup(): string {
  const step1Done = state.pathStates.gameDir.state === 'ok'
  const step2Done = state.pathStates.larpExe.state === 'ok'
  const extraIssue =
    state.pathStates.dataDir.detail === 'Checking…' ? ''
    : state.pathStates.dataDir.state !== 'ok'
      ? t('Data directory: {0}', backendText(state.pathStates.dataDir.detail))
      : state.pathStates.cacheDir.state !== 'ok'
        ? t('Cache directory: {0}', backendText(state.pathStates.cacheDir.detail))
        : ''

  return `
    <section class="onboarding-card" aria-label="${tx('First-time setup')}">
      <ol class="setup-steps">
        <li class="setup-step ${step1Done ? 'done' : 'now'}">
          <span class="step-num">${step1Done ? icons.check : '1'}</span>
          <div class="step-copy">
            <strong>${tx('Choose your game folder')}</strong>
            <small class="${state.pathStates.gameDir.state === 'error' ? 'bad' : ''}">${esc(
              step1Done ? state.config.paths.gameDir : state.pathStates.gameDir.state === 'error' ? backendText(state.pathStates.gameDir.detail) : t('Folder containing game_scarlett_master.exe'),
            )}</small>
          </div>
          <button type="button" id="choose-game" class="btn ${step1Done ? 'sm' : 'primary sm'}" data-pick="gameDir">
            ${icons.folder}<span>${step1Done ? t('Change') : t('Choose Folder')}</span>
          </button>
        </li>
        <li class="setup-step ${step2Done ? 'done' : step1Done ? 'now' : ''}">
          <span class="step-num">${step2Done ? icons.check : '2'}</span>
          <div class="step-copy">
            <strong>${tx('Locate vodka.exe')}</strong>
            <small class="${state.pathStates.larpExe.state === 'error' ? 'bad' : ''}">${esc(
              step2Done ? state.config.paths.larpExe : state.pathStates.larpExe.state === 'error' ? backendText(state.pathStates.larpExe.detail) : t('Found automatically when placed beside the launcher'),
            )}</small>
          </div>
          <button type="button" id="choose-core" class="btn ${step2Done ? 'sm' : step1Done ? 'primary sm' : 'sm'}" data-pick="larpExe">
            ${icons.folder}<span>${step2Done ? t('Change') : t('Browse')}</span>
          </button>
        </li>
      </ol>
      ${
        extraIssue
          ? `<div class="setup-extra-issue">
              <span class="dot warn"></span>
              <span>${esc(extraIssue)}</span>
              <button type="button" class="link-btn" data-jump-settings="game"
                data-focus-path="${state.pathStates.dataDir.state !== 'ok' ? 'dataDir' : 'cacheDir'}">${tx('Fix in Game & Paths')}</button>
            </div>`
          : ''
      }
      <button type="button" class="link-btn review-pc" id="review-pc" data-tab="Setup">
        ${icons.setup}<span>${tx('Review PC recommendations')}</span>
      </button>
    </section>`
}

export { renderFirstRunSetup }
