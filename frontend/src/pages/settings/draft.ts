import type {Settings} from '../../api/settings/types.ts'

/** The settings Save sends, as edited across the Behaviour and Profile tabs */
export interface SettingsDraft {
    name: string
    timezoneText: string
    notifications: boolean
    autoConfirm: boolean
    trimOldThinking: boolean
    suggestNext: boolean
    maxTurnStepsText: string
    foldMode: 'fraction' | 'tokens'
    foldPercentText: string
    foldTokensText: string
    memoryEnabled: boolean
    memoryMaxEntries: number
    memorySliceChars: number
}

export interface SettingsDraftProps {
    draft: SettingsDraft
    onDraft: (change: Partial<SettingsDraft>) => void
}

const browserTimezoneOffsetHours = (): number => -new Date().getTimezoneOffset() / 60

export const draftOf = (settings: Settings | null): SettingsDraft => ({
    name: settings?.name ?? '',
    timezoneText: String(settings?.timezone ?? browserTimezoneOffsetHours()),
    notifications: settings?.notifications_enabled ?? false,
    autoConfirm: settings?.auto_confirm ?? false,
    trimOldThinking: settings?.trim_old_thinking ?? false,
    suggestNext: settings?.suggest_next ?? false,
    maxTurnStepsText: settings?.max_turn_steps != null ? String(settings.max_turn_steps) : '',
    foldMode: settings?.fold_mode ?? 'fraction',
    foldPercentText: String(Math.round((settings?.fold_fraction ?? 0.7) * 100)),
    foldTokensText: String(settings?.fold_tokens ?? 30000),
    memoryEnabled: settings?.memory_enabled ?? true,
    memoryMaxEntries: settings?.memory_max_entries ?? 300,
    memorySliceChars: settings?.memory_slice_chars ?? 3000,
})
