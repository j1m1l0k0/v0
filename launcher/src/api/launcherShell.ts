import { invoke } from '@tauri-apps/api/core'

// Mix into Config. Persist changes through the usual save_config queue.
export interface WindowPreference {
  rememberWindowState: boolean
}

export type CreateShortcutResult = 'created' | 'updated'
export type RemoveShortcutResult = 'removed' | 'restored' | 'absent'

export function createDesktopShortcut(): Promise<CreateShortcutResult> {
  return invoke<CreateShortcutResult>('create_desktop_shortcut')
}

export function removeDesktopShortcut(): Promise<RemoveShortcutResult> {
  return invoke<RemoveShortcutResult>('remove_desktop_shortcut')
}
