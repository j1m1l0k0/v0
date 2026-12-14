import { backendText } from '../backend-text'
import { icons } from '../controls'
import { setNotice } from '../feedback'
import { getLanguage, t } from '../i18n'
import { tx } from '../render'
import { state } from '../state'
import { type SaveSource } from '../types'
import { esc } from '../ui'
import { type Page, views } from '../views'
import { invoke } from '@tauri-apps/api/core'
import { open } from '@tauri-apps/plugin-dialog'

// Folder picks can arrive while the startup PC checks are still running.
async function refreshSaveSources(): Promise<void> {
  const request = ++state.saveSourcesRequest
  const dataDir = state.config.paths.dataDir
  if (!dataDir) return
  try {
    const sources = await invoke<(SaveSource & { chosen: boolean })[]>('find_saves', { dataDir, extra: state.savesExtra })
    if (request !== state.saveSourcesRequest) return
    state.saveSources = sources
    if (state.savesExtra && !sources.some(src => src.chosen)) {
      setNotice(t('No saves found in that folder (looked for data\\7952987A\\saves).'), true)
      state.saveSourcesNotice = state.notice
    } else {
      if (state.saveSourcesNotice && state.notice === state.saveSourcesNotice) setNotice()
      state.saveSourcesNotice = undefined
    }
  } catch (error) {
    if (request !== state.saveSourcesRequest) return
    state.saveSources = []
    setNotice(error, true)
    state.saveSourcesNotice = state.notice
  }
  if (state.tab === 'Saves') views.renderPane()
}

function renderSaves(): string {
  const dataDir = state.config.paths.dataDir
  if (!dataDir) return `<button type="button" class="btn sm" data-jump-settings="game" data-focus-path="dataDir">${tx('Fix in Game & Paths')}</button>`
  const list = state.saveSources ?? []
  const rows = list.length
    ? list
        .map(src => {
          const when = src.newest ? new Date(src.newest * 1000).toLocaleString(getLanguage()) : t('unknown date')
          const result = state.setupResults['saves:' + JSON.stringify([dataDir, src.dataDir])]
          return `
            <article class="runtime-row">
              <div class="runtime-info">
                <div class="runtime-title-line">
                  <span class="dot ok"></span>
                  <h2 class="runtime-title">${tx(src.label)}</h2>
                  <span class="runtime-tag">${tx('Saves: {0}', src.slots)}</span>
                </div>
                <p class="runtime-detail">${tx('{0} · newest {1}', src.dataDir, when)}</p>
                ${result ? `<p class="runtime-files-note">${esc(backendText(result))}</p>` : ''}
              </div>
              <div class="runtime-actions" role="group" aria-label="${esc(src.dataDir)}">
                <button type="button" class="btn sm primary" data-action="saves-import" data-source="${esc(src.dataDir)}" data-destination="${esc(dataDir)}"${state.setupBusy ? ' disabled' : ''}>
                  ${icons.download}<span>${tx('Import saves')}</span>
                </button>
              </div>
            </article>`
        })
        .join('')
    : `<div class="empty-state">${state.saveSources === null ? t('Looking for LarpCity saves…') : t('No LarpCity saves found automatically. Pick the LarpCity folder (the one with larp.exe or its data folder).')}</div>`
  return `
    <section class="runtimes-header-bar">
      <div class="runtimes-summary">
        <div class="runtimes-summary-top">
          <h2 class="card-title" id="saves-heading" tabindex="-1">${tx('Coming from LarpCity?')}</h2>
        </div>
        <p class="runtime-detail">${tx('Save destination')} <bdi dir="ltr" class="mod-path">${esc(dataDir)}</bdi></p>
        <p class="runtime-detail">${tx('Bring your story saves over. Your current VODKA saves are backed up first, never deleted.')}</p>
      </div>
      <div class="runtimes-top-actions">
        <button type="button" class="btn sm" id="saves-browse" data-action="saves-browse">${icons.folder}<span>${tx('Pick folder')}</span></button>
      </div>
    </section>
    <section class="card" aria-label="${tx('LarpCity saves')}">${rows}</section>`
}

const savesPage: Page = {
  render: () => `<div class="runtimes-stack">${renderSaves()}</div>`, restoreFocus: true,
  mounted() {
    if (document.activeElement?.id === 'saves-heading') document.activeElement.scrollIntoView({ block: 'start' })
  },
}

async function runSaveAction(name: string, triggerBtn?: HTMLButtonElement): Promise<void> {
  switch (name) {
    case 'saves-browse': {
      const chosen = await open({ title: t('Select your LarpCity folder'), directory: true, multiple: false })
      if (typeof chosen === 'string') {
        state.savesExtra = chosen
        state.saveSources = null
        if (state.tab === 'Saves') views.renderPane()
        await refreshSaveSources()
      }
      break
    }
    case 'saves-import': {
      const source = triggerBtn?.dataset.source ?? ''
      const dataDir = triggerBtn?.dataset.destination
      if (!dataDir || dataDir !== state.config.paths.dataDir || state.setupBusy || !state.saveSources?.some(src => src.dataDir === source)) break
      const resultKey = 'saves:' + JSON.stringify([dataDir, source])
      state.setupBusy = 'saves'
      views.renderPane()
      try {
        state.setupResults[resultKey] = await invoke<string>('import_saves', { source, dataDir })
      } catch (error) {
        state.setupResults[resultKey] = String(error)
      } finally {
        state.setupBusy = null
        views.renderPane()
      }
      break
    }
  }
}

export { refreshSaveSources, runSaveAction, savesPage }
