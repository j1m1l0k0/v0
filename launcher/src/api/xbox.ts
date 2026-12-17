import { invoke } from '@tauri-apps/api/core'
import type { XboxConfig, XboxStatus } from '../types'

// The backend owns the device-code flow and keeps tokens in the Windows
// Credential Manager. These commands only exchange profile metadata and status;
// no token ever reaches the frontend.
export const xboxStatus = () =>
  invoke<XboxStatus>('xbox_status')

export const saveXboxProfile = (profile: XboxConfig) =>
  invoke<XboxStatus | null>('xbox_save_profile', { profile })

export const deleteXboxProfile = (profileId: string) =>
  invoke<XboxStatus | null>('xbox_delete_profile', { profileId })

export const signInXbox = () =>
  invoke<XboxStatus>('xbox_sign_in')

export const cancelXboxSignIn = () =>
  invoke<XboxStatus | null>('xbox_cancel_sign_in')

export const signOutXbox = () =>
  invoke<XboxStatus | null>('xbox_sign_out')
