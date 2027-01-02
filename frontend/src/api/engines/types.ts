export type EngineKind = 'managed_process' | 'external_url'
export type EngineThinking = 'auto' | 'none' | 'toggle' | 'levels'

export interface Engine {
    id: number
    name: string
    kind: EngineKind
    command: string[]
    working_dir: string
    env: Record<string, string>
    base_url: string
    health_path: string
    startup_timeout_secs: number
    stop_grace_secs: number
    model_name: string
    context_length: number | null
    supports_vision: boolean
    supports_thinking: EngineThinking
    notes: string
    profile_count: number
}

export type EngineIn = Partial<Omit<Engine, 'id' | 'profile_count'>>

export interface EngineProbe {
    reachable: boolean
    latency_ms: number
    health_url: string
    models: string[]
    detected_context: number | null
    detected_vision: boolean | null
    detail: string | null
}

export interface BindEngineModelRequest {
    engine_id: number
    model_name?: string
    display_name?: string
    profile_name?: string
}

export interface BindEngineModelOut {
    model_id: number
    model: string
    display_name: string | null
    profile_id: number
    profile_name: string
}
