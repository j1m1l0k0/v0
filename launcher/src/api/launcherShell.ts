import { invoke } from '@tauri-apps/api/core'
import type { Bootstrap, ProcessStatus } from '../types'

// Call once after mounting the shell, with the same handler as process-status.
// Only bootstrap.notice describes a config error and needs configPath appended.
export function applyStartupStatus(
  boot: Bootstrap & { startupStatus?: ProcessStatus | null },
  onStatus: (status: ProcessStatus) => void,
): void {
  if (boot.startupStatus) onStatus(boot.startupStatus)
}

// Mix into Config. Persist changes through the usual save_config queue.
export interface WindowPreference {
  rememberWindowState: boolean
}

export type CreateShortcutResult = 'created' | 'updated'
export type RemoveShortcutResult = 'removed' | 'absent'

export function createDesktopShortcut(): Promise<CreateShortcutResult> {
  return invoke<CreateShortcutResult>('create_desktop_shortcut')
}

export function removeDesktopShortcut(): Promise<RemoveShortcutResult> {
  return invoke<RemoveShortcutResult>('remove_desktop_shortcut')
}
