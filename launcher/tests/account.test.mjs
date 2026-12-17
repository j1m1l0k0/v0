import assert from 'node:assert/strict'
import test from 'node:test'
import { runInNewContext } from 'node:vm'
import ts from 'typescript'
import { launcherScript, statements } from './launcher-source.mjs'

// Exercise the real Account section logic in a VM; only invoke, the DOM and
// timers are mocked. The API wrappers themselves are included so every
// assertion sees the exact command names and argument shapes.
const accountFunctions = [
  'xboxConfig', 'xboxSessionLabel', 'xboxDot', 'xboxValue', 'renderXboxSection',
  'redrawXbox', 'startXboxPoll', 'stopXboxPoll', 'applyXboxStatus', 'refreshXboxStatus',
  'autoLoadXboxStatus', 'syncXboxInputs', 'updateXboxField', 'withXboxBusy', 'saveXbox', 'deleteXbox',
  'startXboxSignIn', 'cancelXbox', 'signOutXboxAccount', 'runXboxAction',
]
const apiCommands = ['xboxStatus', 'saveXboxProfile', 'deleteXboxProfile', 'signInXbox', 'cancelXboxSignIn', 'signOutXbox']
const parts = statements.filter(node => {
  if (ts.isFunctionDeclaration(node)) return accountFunctions.includes(node.name?.text)
  if (!ts.isVariableStatement(node)) return false
  return node.declarationList.declarations.some(declaration =>
    apiCommands.includes(declaration.name.getText()) || declaration.name.getText() === 'XBOX_POLL_MS')
})
assert.equal(parts.length, accountFunctions.length + apiCommands.length + 1)
const script = launcherScript(parts.map(node => node.getText().replace(/^export /, '')).join('\n'))

const status = overrides => ({
  mode: 'local', gamertag: '', xuid: '', profileId: '', session: 'signedOut', online: false, ...overrides,
})

function fixture(options = {}) {
  const calls = []
  const notices = []
  const saves = []
  const timers = new Map()
  let nextTimer = 1
  let draws = 0
  const replies = {
    xbox_status: status(),
    xbox_save_profile: status({ session: 'signedInOffline' }),
    xbox_delete_profile: status(),
    xbox_sign_in: status({ session: 'signingIn', userCode: 'CODE-1234', verificationUri: 'https://example.test/device' }),
    xbox_cancel_sign_in: status(),
    xbox_sign_out: status(),
    ...options.replies,
  }
  const state = {
    tab: 'Settings',
    settingsTab: 'game',
    config: { xbox: { mode: 'local', gamertag: '', xuid: '', profileId: '', clientId: '' }, ...options.config },
    xboxStatus: options.xboxStatus,
    xboxLoading: false,
    xboxBusy: false,
    xboxError: undefined,
    xboxPoll: undefined,
    xboxRequest: 0,
    async invoke(command, args) {
      calls.push([command, args])
      const reply = replies[command]
      if (reply instanceof Error) throw reply
      return typeof reply === 'function' ? reply(args) : reply ?? null
    },
    window: {
      setInterval(callback, ms) { const id = nextTimer++; timers.set(id, { callback, ms }); return id },
      clearInterval(id) { timers.delete(id) },
    },
    navigator: { clipboard: { writeText: async text => { calls.push(['clipboard', text]) } } },
    drawSettingsTabContent: () => { draws++ },
    el: () => undefined,
    t: text => text,
    esc: text => String(text).replaceAll('&', '&amp;').replaceAll('<', '&lt;').replaceAll('"', '&quot;'),
    tx: text => String(text).replaceAll('&', '&amp;').replaceAll('<', '&lt;').replaceAll('"', '&quot;'),
    backendText: text => String(text),
    icons: { copy: '<copy>', chevron: '<chevron>', refresh: '<refresh>' },
    setNotice: (text, error) => { notices.push({ text, error }) },
    flashCopied: () => {},
    saveConfig: async label => { saves.push(label) },
    confirmAction: async () => options.confirm ?? true,
  }
  runInNewContext(script, state)
  return { state, calls, notices, saves, timers, draws: () => draws }
}

test('local profile renders the saved identity without Microsoft-only controls', () => {
  const { state } = fixture({
    config: { xbox: { mode: 'local', gamertag: 'CJ', xuid: '1234', profileId: 'local-1', clientId: '' } },
    xboxStatus: status({ session: 'signedInOffline', gamertag: 'CJ', xuid: '1234', profileId: 'local-1' }),
  })
  const html = state.renderXboxSection()
  assert.match(html, /<select id="xbox-mode"[^>]*>[\s\S]*?<option value="local" selected>/)
  assert.match(html, /id="xbox-gamertag"[^>]*value="CJ"/)
  assert.match(html, /id="xbox-xuid"[^>]*value="1234"/)
  assert.doesNotMatch(html, /id="xbox-client-id"/)
  assert.doesNotMatch(html, /data-action="xbox-sign-in"/)
  assert.doesNotMatch(html, /data-action="xbox-sign-out"/)
  assert.match(html, /data-action="xbox-save"/)
  assert.match(html, /data-action="xbox-delete"(?! disabled)/)
  assert.match(html, /id="xbox-session">Signed in · Offline</)
  assert.match(html, /id="xbox-online">Offline</)
  assert.match(html, /class="dot hollow" id="xbox-status-dot"/)
  for (const value of ['CJ', '1234', 'local-1']) assert.ok(html.includes(value), value)
})

test('an online session shows the online indicator and a ready status dot', () => {
  const { state } = fixture({ xboxStatus: status({ session: 'signedInOnline', online: true, gamertag: 'Player' }) })
  const html = state.renderXboxSection()
  assert.match(html, /class="dot ok" id="xbox-status-dot"/)
  assert.match(html, /id="xbox-session">Signed in · Online</)
  assert.match(html, /id="xbox-online">Online</)
})

test('a pending device-code sign-in renders the copyable code and only one poll', () => {
  const { state, timers } = fixture()
  const pending = status({
    session: 'signingIn', userCode: 'ABCD-1234', verificationUri: 'https://example.test/device',
  })
  state.applyXboxStatus(pending)
  state.applyXboxStatus(pending)
  assert.equal(timers.size, 1)
  assert.equal([...timers.values()][0].ms, 2000)

  const html = state.renderXboxSection()
  assert.match(html, /id="xbox-device-code"/)
  assert.match(html, /id="xbox-user-code">ABCD-1234</)
  assert.match(html, /https:\/\/example\.test\/device/)
  assert.match(html, /data-action="xbox-copy-code" data-copy="ABCD-1234"/)
  assert.match(html, /data-action="xbox-copy-uri" data-copy="https:\/\/example\.test\/device"/)
  assert.match(html, /progress-track indeterminate/)
  assert.match(html, /data-action="xbox-cancel"/)
  assert.doesNotMatch(html, /data-action="xbox-sign-in"/)
  assert.doesNotMatch(html, /data-action="xbox-sign-out"/)

  state.applyXboxStatus(status({ session: 'signedInOnline', online: true }))
  assert.equal(state.xboxPoll, undefined)
  assert.equal(timers.size, 0)
})

test('the device code and verification link are copied verbatim', async () => {
  const { state, calls } = fixture()
  state.applyXboxStatus(status({ session: 'signingIn', userCode: 'AB-CD', verificationUri: 'https://x.test/?a=1&b=2' }))
  await state.runXboxAction('xbox-copy-code', { dataset: { copy: 'AB-CD' } })
  await state.runXboxAction('xbox-copy-uri', { dataset: { copy: 'https://x.test/?a=1&b=2' } })
  assert.deepEqual(calls, [['clipboard', 'AB-CD'], ['clipboard', 'https://x.test/?a=1&b=2']])
})

test('a failed status request surfaces the error, stops polling and stays retryable', async () => {
  const { state, timers } = fixture({ replies: { xbox_status: new Error('backend offline') } })
  state.applyXboxStatus(status({ session: 'signingIn' }))
  assert.equal(timers.size, 1)

  await state.refreshXboxStatus()
  assert.equal(state.xboxPoll, undefined)
  assert.equal(timers.size, 0)
  assert.equal(state.xboxError, 'Error: backend offline')
  assert.match(state.renderXboxSection(), /class="xbox-error" role="alert">Error: backend offline</)
  assert.match(state.renderXboxSection(), /data-action="xbox-refresh"/)
})

test('a status error from the backend is shown without inventing a session', () => {
  const { state } = fixture()
  state.applyXboxStatus(status({ error: 'device code expired' }))
  assert.equal(state.xboxStatus.session, 'signedOut')
  assert.match(state.renderXboxSection(), /class="xbox-error" role="alert">device code expired</)
})

test('signing out clears the session, the poll and the device code', async () => {
  const { state, calls, notices, timers } = fixture({
    config: { xbox: { mode: 'microsoft', gamertag: '', xuid: '', profileId: '', clientId: 'client-1' } },
    xboxStatus: status({ session: 'signedInOnline', online: true }),
    replies: { xbox_sign_out: status({ session: 'signedOut' }) },
  })
  state.applyXboxStatus(status({ session: 'signingIn', userCode: 'CODE' }))
  assert.equal(timers.size, 1)

  await state.runXboxAction('xbox-sign-out')
  assert.deepEqual(calls.map(([command]) => command), ['xbox_sign_out'])
  assert.equal(state.xboxStatus.session, 'signedOut')
  assert.equal(state.xboxPoll, undefined)
  assert.equal(timers.size, 0)
  assert.deepEqual(notices.at(-1), { text: 'Signed out of Xbox.', error: undefined })
  assert.match(state.renderXboxSection(), /id="xbox-session">Signed out</)
  assert.doesNotMatch(state.renderXboxSection(), /xbox-device-code/)
  assert.match(state.renderXboxSection(), /data-action="xbox-sign-in"/)
})

test('cancelling a sign-in keeps the status in sync and removes the pending panel', async () => {
  const { state, calls, notices } = fixture({ replies: { xbox_cancel_sign_in: status({ session: 'signedOut' }) } })
  state.applyXboxStatus(status({ session: 'signingIn', userCode: 'CODE' }))
  await state.runXboxAction('xbox-cancel')
  assert.deepEqual(calls.map(([command]) => command), ['xbox_cancel_sign_in'])
  assert.equal(state.xboxStatus.session, 'signedOut')
  assert.doesNotMatch(state.renderXboxSection(), /xbox-device-code/)
  assert.equal(notices.at(-1).text, 'Sign-in cancelled.')
})

test('Save registers the active profile id and keeps the config in sync', async () => {
  const { state, calls, saves, notices } = fixture({
    config: { xbox: { mode: 'microsoft', gamertag: 'New', xuid: '', profileId: '', clientId: 'cid' } },
    xboxStatus: status({ profileId: 'profile-9' }),
    replies: { xbox_save_profile: status({ gamertag: 'New', profileId: 'profile-9', session: 'signedInOffline' }) },
  })
  await state.runXboxAction('xbox-save')
  assert.deepEqual(saves, [])
  const [, args] = calls.find(([command]) => command === 'xbox_save_profile')
  assert.deepEqual(structuredClone(args.profile), { mode: 'microsoft', gamertag: 'New', xuid: '', profileId: 'profile-9', clientId: 'cid' })
  assert.equal(state.xboxStatus.profileId, 'profile-9')
  assert.equal(state.config.xbox.profileId, 'profile-9')
  assert.deepEqual(notices.at(-1), { text: 'Xbox profile saved.', error: undefined })
  assert.match(state.renderXboxSection(), /id="xbox-session">Signed in · Offline</)
})

test('a rejected profile keeps the error visible instead of claiming success', async () => {
  const { state, notices } = fixture({
    xboxStatus: status({ profileId: 'profile-9' }),
    replies: { xbox_save_profile: status({ error: 'the gamertag is empty' }) },
  })
  await state.runXboxAction('xbox-save')
  assert.deepEqual(notices.at(-1), { text: 'the gamertag is empty', error: true })
  assert.match(state.renderXboxSection(), /class="xbox-error" role="alert">the gamertag is empty</)
})

test('switching to Microsoft mode redraws and reveals the client ID row', () => {
  const { state, saves, draws } = fixture()
  assert.doesNotMatch(state.renderXboxSection(), /id="xbox-client-id"/)
  state.updateXboxField('mode', 'microsoft')
  assert.equal(state.config.xbox.mode, 'microsoft')
  assert.deepEqual(saves, ['Xbox profile'])
  assert.equal(draws(), 1)
  const html = state.renderXboxSection()
  assert.match(html, /id="xbox-client-id"/)
  assert.match(html, /data-action="xbox-sign-in"[^>]*disabled[^>]*title="Enter your Azure client ID first\."/)
})

test('deleting the active profile clears the local identity after confirmation', async () => {
  const { state, calls, notices } = fixture({
    config: { xbox: { mode: 'local', gamertag: 'CJ', xuid: '1234', profileId: 'profile-9', clientId: '' } },
    xboxStatus: status({ gamertag: 'CJ', xuid: '1234', profileId: 'profile-9', session: 'signedInOffline' }),
    replies: { xbox_delete_profile: status({ session: 'signedInOffline' }) },
  })
  await state.runXboxAction('xbox-delete')
  assert.deepEqual(calls.map(([command]) => command), ['xbox_delete_profile'])
  assert.equal(calls[0][1].profileId, 'profile-9')
  assert.deepEqual(structuredClone(state.config.xbox), { mode: 'local', gamertag: '', xuid: '', profileId: '', clientId: '' })
  assert.deepEqual(notices.at(-1), { text: 'Xbox profile deleted.', error: undefined })
})

test('a failed delete keeps the profile and reports the backend error', async () => {
  const { state, notices } = fixture({
    config: { xbox: { mode: 'local', gamertag: 'CJ', xuid: '1234', profileId: 'profile-9', clientId: '' } },
    xboxStatus: status({ profileId: 'profile-9' }),
    replies: { xbox_delete_profile: status({ error: 'access denied' }) },
  })
  await state.runXboxAction('xbox-delete')
  assert.equal(state.config.xbox.profileId, 'profile-9')
  assert.deepEqual(notices.at(-1), { text: 'access denied', error: true })
})

test('the Account section loads status once and only an explicit refresh retries', async () => {
  const { state, calls } = fixture()
  state.autoLoadXboxStatus()
  await new Promise(resolve => setTimeout(resolve, 0))
  assert.equal(calls.filter(([command]) => command === 'xbox_status').length, 1)
  state.autoLoadXboxStatus()
  await new Promise(resolve => setTimeout(resolve, 0))
  assert.equal(calls.filter(([command]) => command === 'xbox_status').length, 1)
  await state.refreshXboxStatus()
  assert.equal(calls.filter(([command]) => command === 'xbox_status').length, 2)
})

test('a status read that started before a command cannot overwrite its result', async () => {
  const pending = Promise.withResolvers()
  const { state } = fixture({
    xboxStatus: status({ session: 'signedInOnline', online: true }),
    replies: { xbox_status: () => pending.promise, xbox_sign_out: status({ session: 'signedOut' }) },
  })
  const reading = state.refreshXboxStatus()
  await state.runXboxAction('xbox-sign-out')
  assert.equal(state.xboxStatus.session, 'signedOut')
  pending.resolve(status({ session: 'signedInOnline', online: true }))
  await reading
  assert.equal(state.xboxStatus.session, 'signedOut')
})
