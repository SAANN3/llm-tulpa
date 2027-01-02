/** Where the model went, as llama-server reported at startup */
export interface LoadFacts {
    layers_offloaded: number | null
    layers_total: number | null
    buffers: { name: string; mib: number }[]
    /** The context each slot got — with an automatic context, the server's own choice */
    context_per_slot: number | null
}

/** Whether the loaded model is really on the GPU, judged from the launch profile and what the system reports the server holds there */
export interface Placement {
    /** `gpu`; `partial` (some of the model runs on the CPU or sits in system memory); `cpu`; `unknown` (it can't be confirmed on this system) */
    verdict: 'gpu' | 'partial' | 'cpu' | 'unknown'
    /** The answer in a sentence */
    summary: string
    layers_requested: number | null
    layers_total: number | null
    model_mib: number
    /** What the server holds on the GPU itself and in system memory the GPU maps, and the card's own memory
     * and how much of it is free (amdgpu only), when the system reports them */
    memory: { vram_mib: number; system_mib: number; card_total_mib: number | null; card_free_mib: number | null } | null
}

export type RuntimeState = 'stopped' | 'starting' | 'ready' | 'failed' | 'not_installed' | 'external'

export interface RuntimeStatus {
    state: RuntimeState
    profile_id: number | null
    model: string | null
    engine_id: number | null
    engine_name: string | null
    engine_kind: 'builtin_llama' | 'managed_process' | 'external_url' | null
    base_url: string | null
    /** Why it failed, or what is missing */
    detail: string | null
    pid: number | null
    uptime_secs: number | null
    /** Who has a turn running on the loaded profile right now */
    holders: string[]
    /** How many requests are waiting for the model to be free of those turns */
    queued: number
    facts: LoadFacts
    placement: Placement | null
    binary: string | null
    version: string | null
}

export interface RuntimeLogs {
    first: number
    next: number
    lines: string[]
}

export interface SpeedTest {
    reply: string
    prompt_tokens: number | null
    generated_tokens: number | null
    prompt_tokens_per_second: number | null
    generated_tokens_per_second: number | null
    /** The share of drafted tokens the model accepted (0 to 1); null without MTP drafting */
    draft_acceptance: number | null
}

export interface ManagedModel {
    id: number
    /** The file, relative to the model directory */
    file: string
    display_name: string | null
    profile_ids: number[]
    /** Its file is no longer in the model folder */
    file_missing: boolean
}
