/**
 * What to ask the model for on `think`: `false` disables reasoning, `true` enables it at the
 * model's own default effort, and a string requests a specific effort level (e.g. `"low"`) —
 * only meaningful when `ThinkingCapability` reports `kind: 'graduated'`.
 */
export type ThinkChoice = boolean | string

export type StopTarget = 'current' | 'queue' | 'all'

/**
 * What the active model supports for `think`, discovered from its own chat template on every
 * call (never cached). `graduated` lists selectable levels including off when supported;
 * `on_off` is a plain toggle; `unsupported` means the thinking control is hidden entirely.
 */

export type ThinkingCapability =
    | { kind: 'graduated'; modes: string[] }
    | { kind: 'on_off' }
    | { kind: 'unsupported' }

/**
 * Whether a tool call is permitted right now. `escalation`, when present, is a broader scope
 * the tool offers: the user's answer to it (`Allowance`) goes back with `answer`. A `denied` with
 * no `escalation` can't be approved at all.
 */
export type AgentToolPermission =
    | { status: 'allowed' }
    | { status: 'denied'; reason: string; escalation: AgentScopeGrant | null }

export interface AgentScopeGrant {
    /** Opaque: the backend keeps what it needs to apply the answer, the page only shows `ui_message`. */
    scope: unknown
    ui_message: string
}

export interface AgentToolCall {
    permission: AgentToolPermission
    name: string
    arguments: Record<string, unknown>
}

/** How the user answers a permission prompt for one pending tool call. */
export type Allowance = 'permanent' | 'only_now' | 'deny'

/** The answer to one pending tool call: `index` is its position in `TurnState.pending`. */
export interface Decision {
    index: number
    allowance: Allowance
}

export type RunEndReason = 'compacted' | 'answered' | 'failed' | 'stopped' | 'step_limit' | 'waiting_for_permission'

/** How a run ended, kept until the next one starts. */
export interface RunEnded {
    reason: RunEndReason
    /** What failed, for `failed`. */
    detail: string | null
    ended_at: string
    started_at: string
    /** Tokens the run's model calls generated. */
    eval_tokens: number
    /** The HTTP status a failed run would have had; 423 means the model server is in use by someone else. */
    status: number | null
}

export type TurnStatus = 'idle' | 'running' | 'waiting_for_permission'

/** What a chat's turn is doing, for a page that was just opened or reloaded. */
export interface TurnState {
    status: TurnStatus
    started_at: string | null
    /** When the model call in flight started; null while a tool runs or between calls. */
    call_started_at: string | null
    eval_tokens: number
    prompt_tokens: number | null
    /** The step the run is on (1 for the first model call), and the user's step limit when one is set. */
    step: number
    step_limit: number | null
    running_tool: string | null
    tool_started_at: string | null
    /** While waiting for permission: the pending tool calls in order; `Decision.index` points into this list. */
    pending: AgentToolCall[]
    last_end: RunEnded | null
    /** What the model call in flight has written so far; the `reply_piece` events numbered after `seq` continue it */
    reply: ReplySoFar | null
    /** What the model call in flight is doing; the `call_progress` events replace it */
    call: CallStatus | null
    /** The lists of steps of the work going on (a compaction, a plan), oldest first; the `run_steps` events replace them */
    steps: StepList[]
    /** Prompts sent while this turn was still going, oldest first. Each starts once the turn finishes. */
    queued: QueuedMessage[]
}

/** One prompt waiting behind the current turn. `images` is how many pictures are attached; the bytes are not in this poll. */
export interface QueuedMessage {
    compact: boolean
    plugin_source?: string | null
    append_role?: 'user' | 'assistant' | null
    id: number
    prompt: string
    images: number
    file_ids: number[]
}

/** What a model call is for: the reply, or one of the three a compaction makes */
export type CallKind = 'reply' | 'memory' | 'notes' | 'summary' | 'facts'

/** How far the model server has got reading the prompt; `processed` counts the cached part too, so it starts at `cached` */
export interface PromptProgress {
    total: number
    cached: number
    processed: number
    elapsed_ms: number
}

/** What a model call has generated so far, and the server's own speed figure for it */
export interface Generation {
    tokens: number
    tokens_per_second: number
}

/** The model call in flight. `prompt` is null from a server that doesn't report it, `generation` until the first token. */
export interface CallStatus {
    kind: CallKind
    prompt: PromptProgress | null
    generation: Generation | null
}

export type StepState = 'pending' | 'running' | 'done' | 'failed' | 'skipped'

/** Work made of steps: what it is called and its steps in order */
export interface StepList {
    /** Names the list within its run */
    id: number
    title: string
    steps: RunStep[]
}

/** One step of a `StepList`. Nothing in it says what the step does: any step is drawn from these fields. */
export interface RunStep {
    /** Names the step within its list */
    id: string
    label: string
    state: StepState
    /** What the step is doing or came to, in a few words: why it was skipped or failed, what it produced */
    detail: string | null
    /** How far the step has got, when it can count its work */
    progress: StepProgress | null
    /** The model call the step makes, while it runs and what it came to after; kept with the step, so a page opened midway has it too */
    call: CallStatus | null
}

export interface StepProgress {
    done: number
    /** Null for work with no end in sight */
    total: number | null
}

/** A reply being written, as far as its pieces were sent: `number` counts the run's model calls, `seq` the pieces */
export interface ReplySoFar {
    number: number
    seq: number
    thinking: string
    text: string
}

/** Returned by `startTurn`: the run goes on in the background. */
export interface StartTurnOut {
    /** The id the user's own message was stored under. Null while `queued`: it is stored when its run starts. */
    user_message_id: number | null
    /** The turn was still going, so this prompt waits and starts on its own afterwards. */
    queued: boolean
}

/** A chat with a run going on, from `GET /api/agent/runs` */
export interface RunningChat {
    chat_id: number
    /** The chat that started this one as a sub-agent, or null */
    parent_chat_id: number | null
    state: TurnState
}
