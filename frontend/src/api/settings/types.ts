export interface Settings {
    name: string | null
    /** UTC offset in whole hours (e.g. `-5`, `9`), not an IANA timezone name. */
    timezone: number | null
    notifications_enabled: boolean
    theme: string | null
    language: string
    /** Tool-permission prompts are approved automatically instead of waiting for the user. */
    auto_confirm: boolean
    /** Old thinking traces are shortened to their tail in a long chat, and the newest are replayed longer. */
    trim_old_thinking: boolean
    /** After a reply, the model writes one line of what you might send next, shown in the empty message box. */
    suggest_next: boolean
    /** The home page asks the model for a greeting. Off, one line of `static_greeting` is picked at random. An empty list uses the built-in lines. */
    generate_greeting: boolean
    static_greeting: string[]
    /** The home page asks the model for a placeholder line. Off, one line of `static_placeholder` is picked at random. An empty list uses the built-in lines. */
    generate_placeholder: boolean
    static_placeholder: string[]
    /** `fraction`: summarize at `fold_fraction` of the window. `tokens`: at `fold_tokens`. */
    fold_mode: 'fraction' | 'tokens'
    /** Share of the context window, 0.10 to 0.95 */
    fold_fraction: number
    /** Token count the prompt is summarized at, when `fold_mode` is `tokens` */
    fold_tokens: number
    /** How many model calls one turn may make before it is stopped and the model is asked to wrap up; null for no limit. */
    max_turn_steps: number | null
    /** The model learns things about you from your chats and has them in new chats' prompts. */
    memory_enabled: boolean
    /** How many of the entries the model wrote are kept; the ones you wrote are never counted. */
    memory_max_entries: number
    /** How many characters of the memory a chat's system prompt takes. */
    memory_slice_chars: number
    /** Whether a Hugging Face token is set (the token itself is never sent back) */
    has_hf_token: boolean
    /** The speech model voice input uses; null means the first installed one */
    stt_model: string | null
    /** The language voice input is spoken in (`ru`, `en`, ...); null means the model finds it out */
    stt_language: string | null
    llm_provider: string
    active_model: string | null
    /** The launch profile of that model new chats start on; null means its first one */
    launch_profile_id: number | null
}

export interface SettingsUpdate {
    name?: string
    timezone?: number
    notifications_enabled?: boolean
    theme?: string
    language?: string
    auto_confirm?: boolean
    trim_old_thinking?: boolean
    suggest_next?: boolean
    generate_greeting?: boolean
    static_greeting?: string[]
    generate_placeholder?: boolean
    static_placeholder?: string[]
    fold_mode?: 'fraction' | 'tokens'
    fold_fraction?: number
    fold_tokens?: number
    /** The turn step limit, 0 for none */
    max_turn_steps?: number
    memory_enabled?: boolean
    memory_max_entries?: number
    memory_slice_chars?: number
    /** A Hugging Face access token; empty clears it */
    hf_token?: string
    /** The speech model for voice input; empty goes back to the first installed one */
    stt_model?: string
    /** The language voice input is spoken in; empty lets the model find it out */
    stt_language?: string
    llm_provider?: string
    active_model?: string
    /** The launch profile of `active_model`; leaving it out with a new model clears the choice */
    launch_profile_id?: number
}

export interface SystemPromptOut {
    /** The user's custom system prompt — null while the built-in default applies. */
    custom: string | null
    /** Whether the custom prompt is added after the built-in one instead of replacing it. */
    append: boolean
    /** The built-in default system prompt. */
    default: string
}

/** `blacklist` sends every tool except the listed names. `whitelist` sends only the listed names. */
export type ToolMode = 'blacklist' | 'whitelist'

/** The tool selection a new chat copies. */
export interface ToolChoice {
    mode: ToolMode
    tools: string[]
}

export interface SystemPromptUpdate {
    /** The new prompt — null resets it to the built-in default. */
    prompt: string | null
    /** Add the prompt after the built-in one instead of replacing it. */
    append: boolean
}
