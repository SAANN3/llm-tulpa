import {useState, type ReactNode} from 'react'
import type {Engine, EngineIn, EngineKind, EngineThinking} from '../../api/engines/types'
import {errorReason} from '../../utils/error-reason.ts'
import {numberText, parseNumber} from '../../utils/parse-number.ts'
import {Button, Div, Input, Label, Select, TextField, ToggleSwitch} from '../primitives'
import {Popup} from './base/popup.tsx'
import {PopupActions} from './base/popup-actions.tsx'

const KIND_LABELS: Record<EngineKind, string> = {
    managed_process: 'Managed local process (auto-swap)',
    external_url: 'External OpenAI URL (always running)',
}

const THINKING_LABELS: Record<EngineThinking, string> = {
    auto: 'Auto (inspect GGUF / /props)',
    none: 'None (no thinking mode)',
    toggle: 'On / Off toggle',
    levels: 'Levels (low / medium / high)',
}

interface EngineTemplate {
    label: string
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
}

const TEMPLATES: EngineTemplate[] = [
    {
        label: 'NoTensorStrata',
        name: 'NoTensorStrata',
        kind: 'managed_process',
        command: ['python3', '-m', 'serve.server', '--host', '127.0.0.1', '--port', '8085'],
        working_dir: '/path/to/qwen4-strata',
        env: {},
        base_url: 'http://127.0.0.1:8085',
        health_path: '/health',
        startup_timeout_secs: 180,
        stop_grace_secs: 15,
        model_name: 'qwen4-35b-a3b-iq2_xxs',
        context_length: 131072,
        supports_vision: true,
        supports_thinking: 'toggle',
        notes: 'Managed NoTensorStrata OpenAI-compatible server.',
    },
    {
        label: 'vLLM / SGLang',
        name: 'vLLM Local',
        kind: 'managed_process',
        command: ['vllm', 'serve', 'Qwen/Qwen3-32B', '--host', '127.0.0.1', '--port', '8000'],
        working_dir: '',
        env: {},
        base_url: 'http://127.0.0.1:8000',
        health_path: '/v1/models',
        startup_timeout_secs: 240,
        stop_grace_secs: 20,
        model_name: 'Qwen/Qwen3-32B',
        context_length: 32768,
        supports_vision: false,
        supports_thinking: 'toggle',
        notes: 'Managed vLLM / SGLang local OpenAI server.',
    },
    {
        label: 'External URL',
        name: 'External OpenAI Server',
        kind: 'external_url',
        command: [],
        working_dir: '',
        env: {},
        base_url: 'http://127.0.0.1:8085',
        health_path: '/health',
        startup_timeout_secs: 30,
        stop_grace_secs: 10,
        model_name: '',
        context_length: null,
        supports_vision: false,
        supports_thinking: 'auto',
        notes: 'Already-running OpenAI-compatible server (no process control).',
    },
]

const Field = ({label, hint, children}: { label: string; hint?: string; children: ReactNode }) => (
    <Div className="field">
        <Label className="field__label" text={label}/>
        {children}
        {hint ? <Label variant="secondary" className="field__help" text={hint}/> : null}
    </Div>
)

const formatCommand = (argv: string[]): string => argv.join('\n')

const parseCommand = (raw: string): string[] => {
    const trimmed = raw.trim()
    if (!trimmed) return []
    if (trimmed.startsWith('[')) {
        const parsed: unknown = JSON.parse(trimmed)
        if (!Array.isArray(parsed) || !parsed.every((item) => typeof item === 'string')) {
            throw new Error('JSON command must be an array of strings.')
        }
        return parsed.map((s) => s.trim()).filter(Boolean)
    }
    return trimmed
        .split('\n')
        .map((line) => line.trim())
        .filter(Boolean)
}

const formatEnv = (env: Record<string, string>): string =>
    Object.entries(env)
        .map(([k, v]) => `${k}=${v}`)
        .join('\n')

const parseEnv = (raw: string): Record<string, string> => {
    const out: Record<string, string> = {}
    for (const line of raw.split('\n')) {
        const trimmed = line.trim()
        if (!trimmed || trimmed.startsWith('#')) continue
        const eq = trimmed.indexOf('=')
        if (eq <= 0) {
            throw new Error(`Invalid environment line "${trimmed}" (expected KEY=VALUE).`)
        }
        const key = trimmed.slice(0, eq).trim()
        const value = trimmed.slice(eq + 1)
        out[key] = value
    }
    return out
}

export interface EngineEditorPopupProps {
    open: boolean
    /** Engine being edited; null creates a new one */
    engine: Engine | null
    /** Optional initial values when duplicating an existing engine */
    initial?: EngineIn | null
    onSave: (input: EngineIn) => Promise<void>
    onClose: () => void
}

const EngineForm = ({engine, initial, onSave, onClose}: Omit<EngineEditorPopupProps, 'open'>) => {
    const seed = engine ?? initial ?? null
    const [name, setName] = useState(seed?.name ?? '')
    const [kind, setKind] = useState<EngineKind>(seed?.kind ?? 'managed_process')
    const [commandText, setCommandText] = useState(formatCommand(seed?.command ?? []))
    const [workingDir, setWorkingDir] = useState(seed?.working_dir ?? '')
    const [envText, setEnvText] = useState(formatEnv(seed?.env ?? {}))
    const [baseUrl, setBaseUrl] = useState(seed?.base_url ?? 'http://127.0.0.1:8085')
    const [healthPath, setHealthPath] = useState(seed?.health_path ?? '/health')
    const [startupTimeout, setStartupTimeout] = useState(String(seed?.startup_timeout_secs ?? 180))
    const [stopGrace, setStopGrace] = useState(String(seed?.stop_grace_secs ?? 15))
    const [modelName, setModelName] = useState(seed?.model_name ?? '')
    const [contextLength, setContextLength] = useState(numberText(seed?.context_length ?? null))
    const [supportsVision, setSupportsVision] = useState(seed?.supports_vision ?? false)
    const [supportsThinking, setSupportsThinking] = useState<EngineThinking>(seed?.supports_thinking ?? 'auto')
    const [notes, setNotes] = useState(seed?.notes ?? '')
    const [error, setError] = useState<string | null>(null)
    const [saving, setSaving] = useState(false)

    const applyTemplate = (t: EngineTemplate) => {
        setName(t.name)
        setKind(t.kind)
        setCommandText(formatCommand(t.command))
        setWorkingDir(t.working_dir)
        setEnvText(formatEnv(t.env))
        setBaseUrl(t.base_url)
        setHealthPath(t.health_path)
        setStartupTimeout(String(t.startup_timeout_secs))
        setStopGrace(String(t.stop_grace_secs))
        setModelName(t.model_name)
        setContextLength(numberText(t.context_length))
        setSupportsVision(t.supports_vision)
        setSupportsThinking(t.supports_thinking)
        setNotes(t.notes)
        setError(null)
    }

    const save = async () => {
        setSaving(true)
        setError(null)
        try {
            const command = kind === 'managed_process' ? parseCommand(commandText) : []
            const env = kind === 'managed_process' ? parseEnv(envText) : {}
            await onSave({
                name: name.trim(),
                kind,
                command,
                working_dir: kind === 'managed_process' ? workingDir.trim() : '',
                env,
                base_url: baseUrl.trim(),
                health_path: healthPath.trim() || '/health',
                startup_timeout_secs: parseNumber(startupTimeout) ?? 180,
                stop_grace_secs: parseNumber(stopGrace) ?? 15,
                model_name: modelName.trim(),
                context_length: parseNumber(contextLength),
                supports_vision: supportsVision,
                supports_thinking: supportsThinking,
                notes: notes.trim(),
            })
            onClose()
        } catch (e) {
            setError(errorReason(e, e instanceof Error ? e.message : 'Could not save the engine.'))
        } finally {
            setSaving(false)
        }
    }

    const kindOptions = Object.values(KIND_LABELS)
    const thinkingOptions = Object.values(THINKING_LABELS)

    return (
        <>
            {!engine ? (
                <Div className="engines__templates">
                    <Label variant="secondary" className="field__label" text="Quick templates"/>
                    <Div className="models__toolbar">
                        {TEMPLATES.map((t) => (
                            <Button key={t.label} variant="secondary" text={t.label} onClicked={() => applyTemplate(t)}/>
                        ))}
                    </Div>
                </Div>
            ) : null}

            <Field label="Name">
                <Input text={name} onChanged={setName} placeholder="e.g. Qwen4 Strata DFlash2"/>
            </Field>

            <Field label="Engine type"
                   hint={kind === 'managed_process'
                       ? 'Tulpa spawns this process in its own process group, streams logs, and auto-swaps it with llama.cpp and other engines.'
                       : 'Tulpa probes health and routes requests to this URL without starting or stopping a process.'}>
                <Select
                    values={kindOptions}
                    selected={KIND_LABELS[kind]}
                    onChosen={(label) => {
                        const found = (Object.entries(KIND_LABELS) as [EngineKind, string][]).find(([, v]) => v === label)
                        if (found) setKind(found[0])
                    }}
                />
            </Field>

            <Div className="models__fields">
                <Field label="Endpoint URL" hint="OpenAI-compatible base URL (no trailing /v1)">
                    <Input text={baseUrl} onChanged={setBaseUrl} placeholder="http://127.0.0.1:8085"/>
                </Field>
                <Field label="Health path" hint="Must return HTTP 200 when ready (falls back to /v1/models on 404)">
                    <Input text={healthPath} onChanged={setHealthPath} placeholder="/health"/>
                </Field>
            </Div>

            {kind === 'managed_process' ? (
                <>
                    <Field label="Command (argv)"
                           hint="One argument per line, or a JSON string array (no shell). Optional placeholders: {model}, {model_file}, {context}. Profile Extra arguments are appended at the end. Paths are resolved where the backend runs (native host vs Docker container).">
                        <TextField
                            className="engines__textarea"
                            text={commandText}
                            onChanged={setCommandText}
                            placeholder={'python3\n-m\nserve.server\n--host\n127.0.0.1\n--port\n8085'}
                        />
                    </Field>
                    <Field label="Working directory" hint="Optional directory where the process starts.">
                        <Input text={workingDir} onChanged={setWorkingDir} placeholder="/path/to/engine"/>
                    </Field>
                    <Field label="Environment variables" hint="Optional KEY=VALUE pairs, one per line.">
                        <TextField
                            className="engines__textarea engines__textarea--short"
                            text={envText}
                            onChanged={setEnvText}
                            placeholder="HIP_VISIBLE_DEVICES=0"
                        />
                    </Field>
                    <Div className="models__fields">
                        <Field label="Startup timeout (s)" hint="5–1800 seconds">
                            <Input text={startupTimeout} onChanged={setStartupTimeout}/>
                        </Field>
                        <Field label="Stop grace (s)" hint="SIGTERM wait before SIGKILL (1–120s)">
                            <Input text={stopGrace} onChanged={setStopGrace}/>
                        </Field>
                    </Div>
                </>
            ) : null}

            <Div className="models__fields">
                <Field label="Wire model name" hint="Optional `model` field sent to /v1/chat/completions">
                    <Input text={modelName} onChanged={setModelName} placeholder="leave empty to use Tulpa model name"/>
                </Field>
                <Field label="Context window (tokens)" hint="Fallback when /props is not served">
                    <Input text={contextLength} onChanged={setContextLength} placeholder="auto"/>
                </Field>
            </Div>

            <Field label="Thinking mode">
                <Select
                    values={thinkingOptions}
                    selected={THINKING_LABELS[supportsThinking]}
                    onChosen={(label) => {
                        const found = (Object.entries(THINKING_LABELS) as [EngineThinking, string][]).find(([, v]) => v === label)
                        if (found) setSupportsThinking(found[0])
                    }}
                />
            </Field>

            <Div className="field__row">
                <Label className="field__row-label" text="Supports vision (images)"/>
                <ToggleSwitch toggled={supportsVision} onToggled={setSupportsVision}/>
            </Div>

            <Field label="Notes">
                <Input text={notes} onChanged={setNotes} placeholder="Optional reminder about hardware or flags"/>
            </Field>

            <Label variant="secondary" className="field__help"
                   text="Contract: server must expose GET <health_path> (200 OK) and POST /v1/chat/completions (OpenAI streaming & tools). Managed processes must exit cleanly on SIGTERM to release VRAM."/>

            {error ? <Label variant="secondary" className="models__error" text={error}/> : null}
            <PopupActions
                confirmLabel={saving ? 'Saving…' : 'Save'}
                confirmDisabled={saving || !name.trim() || !baseUrl.trim()}
                onConfirm={() => void save()}
                onCancel={onClose}
                emphasis="confirm"
            />
        </>
    )
}

export const EngineEditorPopup = ({open, engine, initial, onSave, onClose}: EngineEditorPopupProps) => (
    <Popup open={open} title={engine ? `Edit ${engine.name}` : 'New inference engine'} width={600} actions={[]} onClose={onClose}>
        {open ? <EngineForm engine={engine} initial={initial} onSave={onSave} onClose={onClose}/> : null}
    </Popup>
)
