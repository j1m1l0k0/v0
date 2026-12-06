import type { Definition, LaunchOptions, Paths, SettingsCategory } from './types'

export interface PathFieldMeta {
  key: keyof Paths
  label: string
  shortLabel: string
  optional?: boolean
  ext?: string
  help: string
}

export const pathFields: PathFieldMeta[] = [
  {
    key: 'gameDir',
    label: 'Game Folder',
    shortLabel: 'Game',
    help: 'Folder containing game_scarlett_master.exe',
  },
  {
    key: 'larpExe',
    label: 'LARP Executable',
    shortLabel: 'larp.exe',
    ext: 'exe',
    help: 'Path to larp.exe',
  },
  {
    key: 'dataDir',
    label: 'Data Directory',
    shortLabel: 'Data',
    help: 'LARP_DATA_DIR · saves & settings.ini',
  },
  {
    key: 'cacheDir',
    label: 'Cache Directory',
    shortLabel: 'Cache',
    help: 'LARP_CACHE_DIR · shader & pipeline cache',
  },
  {
    key: 'bindings',
    label: 'M&K Bindings',
    shortLabel: 'Bindings',
    optional: true,
    ext: 'ini',
    help: 'Optional bindings.ini · LARP_MNK_BINDINGS',
  },
  {
    key: 'shaderReplace',
    label: 'Shader Replacements',
    shortLabel: 'Shaders',
    optional: true,
    help: 'Optional override folder · LARP_SHADER_REPLACE',
  },
]

export type LaunchControlType = 'segmented' | 'select' | 'toggle' | 'integer' | 'decimal' | 'dll'

export interface LaunchFieldMeta {
  key: keyof LaunchOptions
  label: string
  description: string
  control: LaunchControlType
  choices?: [string, string][]
  placeholder?: string
  unit?: string
  min?: number
  max?: number
}

const pairChoices = (...values: string[]): [string, string][] => values.map(v => [v, v])

export const launchFields: LaunchFieldMeta[] = [
  {
    key: 'console',
    label: 'Console Profile',
    description: 'Target console model and memory layout presented to the title.',
    control: 'segmented',
    choices: [
      ['series-x', 'Series X'],
      ['series-s', 'Series S'],
    ],
  },
  {
    key: 'skipIntro',
    label: 'Skip Intro',
    description: 'Passes -skipToIIS on launch to skip startup logos.',
    control: 'toggle',
  },
  {
    key: 'streamBudget',
    label: 'Stream Budget',
    description: 'Caps texture and geometry streaming memory requested by the title.',
    control: 'integer',
    min: 1,
    placeholder: 'Default',
    unit: 'MB',
  },
  {
    key: 'cardBudget',
    label: 'Card VRAM Budget',
    description: 'Caps the VRAM allocation budget used by the compatibility layer.',
    control: 'integer',
    min: 1,
    placeholder: 'Default',
    unit: 'MB',
  },
  {
    key: 'ultimateEdition',
    label: 'Ultimate Edition',
    description: 'Owned add-on entitlement · 9PN4LLBR8RCH',
    control: 'toggle',
  },
  {
    key: 'viceCityPack',
    label: 'Vice City Pack',
    description: 'Owned add-on entitlement · 9PLVSSH8849X',
    control: 'toggle',
  },
  {
    key: 'dlssPreset',
    label: 'DLSS Render Preset',
    description: 'Transformer / CNN render preset for DLSS. Layer defaults to Preset K.',
    control: 'select',
    choices: [['default', 'Default (K)'], ...pairChoices('K', 'J', 'E', 'D', 'C', 'B', 'A')],
  },
  {
    key: 'mfgUnlocker',
    label: 'MFG Unlocker DLL',
    description: 'Optional multi-frame-generation DLL passed via LARP_MFG_UNLOCKER.',
    control: 'dll',
  },
  {
    key: 'rt',
    label: 'Ray Tracing',
    description: 'Hardware ray tracing, or empty ray-tracing bindings when turned off.',
    control: 'segmented',
    choices: [
      ['hardware', 'Hardware'],
      ['off', 'Off'],
    ],
  },
  {
    key: 'mipBias',
    label: 'Texture Mip Bias',
    description: 'Overrides layer texture mip bias. Negative values produce sharper textures.',
    control: 'decimal',
    placeholder: 'Auto',
  },
  {
    key: 'subrenderWorkers',
    label: 'Subrender Workers',
    description: 'Command recording threads. Current LARP builds expect 5–8 workers.',
    control: 'select',
    choices: pairChoices(...Array.from({ length: 16 }, (_, i) => String(i + 1))),
  },
  {
    key: 'lazyPipelines',
    label: 'Lazy Pipelines',
    description: 'Compiles GPU pipelines on first draw instead of preloading at startup.',
    control: 'toggle',
  },
  {
    key: 'perfOverlay',
    label: 'Performance Overlay',
    description: 'Displays the built-in LARP frame-time and VRAM overlay at startup (F9).',
    control: 'toggle',
  },
  {
    key: 'dstorageCacheGb',
    label: 'DirectStorage Cache Cap',
    description: 'Maximum decoded data kept in the DirectStorage cache.',
    control: 'integer',
    min: 0,
    placeholder: '256',
    unit: 'GB',
  },
]

export interface SettingsSectionMeta {
  id: Exclude<SettingsCategory, 'all' | 'advanced'>
  name: string
  shortName: string
  description: string
  fields: string[]
}

export const settingsSections: SettingsSectionMeta[] = [
  {
    id: 'display',
    name: 'Display & Launch',
    shortName: 'Display & Launch',
    description: 'Console target, resolution, frame-rate cap, budgets, and launch flags.',
    fields: [
      'console',
      'resolution',
      'frame_rate',
      'skipIntro',
      'streamBudget',
      'cardBudget',
      'ultimateEdition',
      'viceCityPack',
    ],
  },
  {
    id: 'upscaling',
    name: 'Upscaling & Frame Gen',
    shortName: 'Upscaling & FG',
    description: 'DLSS / FSR upscaling, sharpening, frame generation, and low-latency pacing.',
    fields: [
      'upscaler',
      'upscaler_mode',
      'dlssPreset',
      'upscaler_sharpening',
      'frame_generation',
      'frame_generator',
      'mfgUnlocker',
      'reflex',
    ],
  },
  {
    id: 'performance',
    name: 'Performance & RT',
    shortName: 'Performance & RT',
    description: 'Ray tracing, texture memory, worker threads, and pipeline compilation.',
    fields: [
      'rt',
      'texture_detail',
      'mipBias',
      'subrenderWorkers',
      'lazyPipelines',
      'perfOverlay',
      'dstorageCacheGb',
    ],
  },
  {
    id: 'picture',
    name: 'Picture',
    shortName: 'Picture',
    description: 'Native render scale, anti-aliasing, motion blur, gamma, and sync interval.',
    fields: [
      'scaling_mode',
      'taa',
      'motion_blur',
      'motion_blur_limit',
      'motion_blur_scale',
      'gamma',
      'sync_interval',
    ],
  },
]

export const categoryPills: { id: SettingsCategory; label: string }[] = [
  { id: 'all', label: 'All' },
  { id: 'display', label: 'Display & Launch' },
  { id: 'upscaling', label: 'Upscaling & Frame Gen' },
  { id: 'performance', label: 'Performance & RT' },
  { id: 'picture', label: 'Picture' },
  { id: 'advanced', label: 'Advanced' },
]

export interface SegmentedOption {
  value: string
  label: string
  /** Optional raw setting values that visually highlight this segment (e.g. 'off' maps to 'default' when default is off). */
  matches?: string[]
}

export const segmentedTitleControls: Record<string, SegmentedOption[]> = {
  frame_rate: [
    { value: 'default', label: 'Auto' },
    { value: '30', label: '30' },
    { value: '40', label: '40' },
    { value: '60', label: '60' },
  ],
  upscaler: [
    { value: 'default', label: 'Auto' },
    { value: 'off', label: 'Off' },
    { value: 'dlss', label: 'DLSS' },
    { value: 'fsr', label: 'FSR' },
  ],
  frame_generation: [
    { value: 'default', label: 'Off', matches: ['default', 'off'] },
    { value: '2x', label: '2×' },
    { value: '3x', label: '3×' },
    { value: '4x', label: '4×' },
  ],
  frame_generator: [
    { value: 'default', label: 'Auto' },
    { value: 'dlss', label: 'DLSS' },
    { value: 'fsr', label: 'FSR' },
  ],
  reflex: [
    { value: 'default', label: 'Auto' },
    { value: 'off', label: 'Off' },
    { value: 'on', label: 'On' },
    { value: 'boost', label: 'Boost' },
  ],
  texture_detail: [
    { value: 'default', label: 'Full', matches: ['default', 'full'] },
    { value: '1 level down', label: '−1 Level' },
    { value: '2 levels down', label: '−2 Levels' },
  ],
  taa: [
    { value: 'default', label: 'Auto' },
    { value: '0', label: 'Off (0)' },
    { value: '1', label: '1' },
    { value: '2', label: '2' },
  ],
  motion_blur: [
    { value: 'default', label: 'Auto' },
    { value: 'off', label: 'Off' },
    { value: 'on', label: 'On' },
  ],
}

export function isBinarySwitchDef(def: Definition): boolean {
  return def.choices.length === 2 && def.choices[0] === 'off' && def.choices[1] === 'on'
}

export function advancedGroup({ key }: Definition): string {
  if (key.includes('shadow') || key.startsWith('rt_') || key === 'bvh_quality') return 'Shadows & Ray Tracing'
  if (
    /(lighting|illumination|transmission|subsurface|volumetrics|lens_flares|timecycle)/.test(key) &&
    !key.startsWith('water_')
  ) {
    return 'Lighting & Global Illumination'
  }
  if (/(water|mirror|reflection|ssro)/.test(key)) return 'Water & Reflections'
  if (key.startsWith('vehicle_') || key.startsWith('ped_')) return 'World, Vehicles & Peds'
  if (/(lod|texture|tex_|mip|cull|imposter)/.test(key) && !key.startsWith('weapon_')) return 'LOD & Streaming'
  return 'World, Vehicles & Peds'
}

export const advancedGroups = [
  'Shadows & Ray Tracing',
  'Lighting & Global Illumination',
  'Water & Reflections',
  'LOD & Streaming',
  'World, Vehicles & Peds',
]

export const runtimeHighlights: Record<string, string> = {
  agility: 'Core D3D12',
  sdl: 'Window & Input',
  dlss: 'RTX Upscaling',
  fsr: 'FSR + RTX 30-Series FG',
  streamline: 'RTX 40/50 DLSS FG',
}

/* Crisp 1.5px stroke monochrome SVG icons (100% inline, CSP 'self' compliant) */
export const icons = {
  brand: `<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.75" aria-hidden="true"><rect x="3" y="3" width="18" height="18" rx="3"/><path d="M9 7.5v9h6.5" stroke-linecap="square"/></svg>`,
  play: `<svg viewBox="0 0 16 16" fill="currentColor" aria-hidden="true"><path d="M4.2 2.8a.6.6 0 0 1 .9-.52l8.1 4.8a.6.6 0 0 1 0 1.04l-8.1 4.8a.6.6 0 0 1-.9-.52V2.8Z"/></svg>`,
  stop: `<svg viewBox="0 0 16 16" fill="currentColor" aria-hidden="true"><rect x="3.5" y="3.5" width="9" height="9" rx="1.2"/></svg>`,
  shaders: `<svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M8 2.2 13.5 5.4v5.2L8 13.8 2.5 10.6V5.4L8 2.2Z"/><path d="M2.5 5.4 8 8.6l5.5-3.2M8 8.6v5.2"/></svg>`,
  settings: `<svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" aria-hidden="true"><path d="M2.5 4.2h11M2.5 8h11M2.5 11.8h11"/><circle cx="5.5" cy="4.2" r="1.5" fill="var(--bg-elevated)"/><circle cx="10.5" cy="8" r="1.5" fill="var(--bg-elevated)"/><circle cx="6.8" cy="11.8" r="1.5" fill="var(--bg-elevated)"/></svg>`,
  runtimes: `<svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M8 2 13.5 5 8 8 2.5 5 8 2Z"/><path d="M2.5 8 8 11l5.5-3"/><path d="M2.5 11 8 14l5.5-3"/></svg>`,
  console: `<svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><rect x="2" y="2.5" width="12" height="11" rx="1.8"/><path d="M4.8 6.4 7 8.4l-2.2 2M8.4 10.4h2.8"/></svg>`,
  palette: `<svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.4" aria-hidden="true"><circle cx="8" cy="8" r="5.8"/><path d="M8 2.2a5.8 5.8 0 0 1 0 11.6V2.2Z" fill="currentColor"/></svg>`,
  search: `<svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" aria-hidden="true"><circle cx="7.2" cy="7.2" r="4.5"/><path d="m10.8 10.8 2.8 2.8"/></svg>`,
  revert: `<svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M4 5.5H10a3.5 3.5 0 1 1 0 7H6.5"/><path d="M6.2 3.2 3.8 5.5l2.4 2.3"/></svg>`,
  folder: `<svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M2 4.2A1.2 1.2 0 0 1 3.2 3h3l1.3 1.5h5.3A1.2 1.2 0 0 1 14 5.7v6.1a1.2 1.2 0 0 1-1.2 1.2H3.2A1.2 1.2 0 0 1 2 11.8V4.2Z"/></svg>`,
  copy: `<svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><rect x="5.5" y="5.5" width="8" height="8" rx="1.2"/><path d="M10.5 5.5V3.7A1.2 1.2 0 0 0 9.3 2.5H3.7a1.2 1.2 0 0 0-1.2 1.2v5.6a1.2 1.2 0 0 0 1.2 1.2h1.8"/></svg>`,
  check: `<svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="m3.5 8.4 3 3 6-6.4"/></svg>`,
  shieldCheck: `<svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M8 2 13 4v4c0 3.1-2.1 5.1-5 6-2.9-.9-5-2.9-5-6V4l5-2Z"/><path d="m5.8 8.1 1.5 1.5 3.1-3.3"/></svg>`,
  chevron: `<svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="m4.5 6.2 3.5 3.6 3.5-3.6"/></svg>`,
  close: `<svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" aria-hidden="true"><path d="m4.2 4.2 7.6 7.6M11.8 4.2l-7.6 7.6"/></svg>`,
  spark: `<svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M8 2.2v11.6M2.2 8h11.6M4.2 4.2l7.6 7.6M11.8 4.2l-7.6 7.6"/></svg>`,
  refresh: `<svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M13 8a5 5 0 1 1-1.3-3.4L13 6"/><path d="M13 2.8V6H9.8"/></svg>`,
  download: `<svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M8 2.5v7.8M5 7.5 8 10.6l3-3.1M3 13h10"/></svg>`,
  upload: `<svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M8 10.5V2.7M5 5.6 8 2.5l3 3.1M3 13h10"/></svg>`,
  info: `<svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" aria-hidden="true"><circle cx="8" cy="8" r="5.8"/><path d="M8 7.3v3.5"/><circle cx="8" cy="5.1" r=".6" fill="currentColor" stroke="none"/></svg>`,
}
