import {useEffect, useState} from 'react'
import {bindEngineModel} from '../../api/engines/bind-model'
import {createEngine} from '../../api/engines/create'
import {deleteEngine} from '../../api/engines/remove'
import {startEngine} from '../../api/engines/start'
import {testEngine} from '../../api/engines/test'
import type {Engine, EngineIn, EngineProbe} from '../../api/engines/types'
import {updateEngine} from '../../api/engines/update'
import {getInstallStatus, getInstallUpdates, type Installed, type InstallUpdates} from '../../api/runtime/install'
import {stopRuntime} from '../../api/runtime/stop'
import type {RuntimeStatus} from '../../api/runtime/types'
import {errorReason} from '../../utils/error-reason.ts'
import {EngineSetup} from '../engine-setup.tsx'
import {ConfirmPopup} from '../popups/base/confirm-popup.tsx'
import {EngineEditorPopup} from '../popups/engine-editor-popup.tsx'
import {Button, Div, Label} from '../primitives'

export interface EnginesPanelProps {
    status: RuntimeStatus | null
    engines: Engine[]
    isOwner: boolean
    onChanged: () => void
}

const probeSummary = (probe: EngineProbe): string => {
    if (!probe.reachable) {
        return `Unreachable (${probe.latency_ms} ms): ${probe.detail ?? probe.health_url}`
    }
    return [
        `Healthy (${probe.latency_ms} ms)`,
        probe.models.length > 0 ? `models: ${probe.models.slice(0, 3).join(', ')}` : null,
        probe.detected_context ? `ctx ${probe.detected_context}` : null,
        probe.detected_vision != null ? (probe.detected_vision ? 'vision' : 'text-only') : null,
    ].filter(Boolean).join(' · ')
}

const engineCapabilities = (e: Engine): string =>
    [
        e.kind === 'managed_process' ? 'managed process' : 'external URL',
        e.base_url,
        e.model_name ? `model: ${e.model_name}` : null,
        e.context_length ? `${e.context_length} ctx` : null,
        e.supports_vision ? 'vision' : null,
        e.supports_thinking !== 'auto' ? `thinking: ${e.supports_thinking}` : null,
        `${e.profile_count} profile${e.profile_count === 1 ? '' : 's'}`,
    ].filter(Boolean).join(' · ')

/** Manages inference engines: the pinned built-in llama.cpp runtime (with its installer/updater)
 * plus custom OpenAI-compatible local processes and external endpoints for automatic swapping. */
export const EnginesPanel = ({status, engines, isOwner, onChanged}: EnginesPanelProps) => {
    const [installed, setInstalled] = useState<Installed | null>(null)
    const [updates, setUpdates] = useState<InstallUpdates | null>(null)
    const [showUpdater, setShowUpdater] = useState(false)
    const [busyId, setBusyId] = useState<number | null>(null)
    const [messages, setMessages] = useState<Record<number, { text: string; bad?: boolean }>>({})
    const [editor, setEditor] = useState<{ engine: Engine | null; initial?: EngineIn | null } | null>(null)
    const [removing, setRemoving] = useState<Engine | null>(null)
    const [error, setError] = useState<string | null>(null)

    useEffect(() => {
        if (!isOwner) return
        getInstallStatus().then((s) => setInstalled(s.installed)).catch(() => undefined)
        getInstallUpdates().then(setUpdates).catch(() => undefined)
    }, [isOwner])

    const builtinRunning = status?.state === 'ready' && status.engine_id == null && status.engine_kind === 'builtin_llama'
    const updateAvailable =
        installed != null &&
        installed.source !== 'custom' &&
        updates?.latest != null &&
        updates.latest !== installed.tag

    const setRowMessage = (id: number, text: string, bad = false) => {
        setMessages((prev) => ({...prev, [id]: {text, bad}}))
    }

    const onStart = async (engine: Engine) => {
        setBusyId(engine.id)
        setError(null)
        setRowMessage(engine.id, engine.kind === 'managed_process' ? 'Starting…' : 'Connecting…')
        try {
            await startEngine(engine.id)
            setRowMessage(engine.id, 'Active.')
        } catch (e) {
            setRowMessage(engine.id, errorReason(e, 'Could not start the engine.'), true)
        } finally {
            setBusyId(null)
            onChanged()
        }
    }

    const onStop = async (engine: Engine) => {
        setBusyId(engine.id)
        setError(null)
        try {
            await stopRuntime()
            setRowMessage(engine.id, 'Stopped.')
        } catch (e) {
            setRowMessage(engine.id, errorReason(e, 'Could not stop the engine.'), true)
        } finally {
            setBusyId(null)
            onChanged()
        }
    }

    const onTest = async (engine: Engine) => {
        setBusyId(engine.id)
        setError(null)
        try {
            const active = status?.engine_id === engine.id && status.state === 'ready'
            const probe = await testEngine(engine.id, !active && engine.kind === 'managed_process')
            setRowMessage(engine.id, probeSummary(probe), !probe.reachable)
        } catch (e) {
            setRowMessage(engine.id, errorReason(e, 'Engine check failed.'), true)
        } finally {
            setBusyId(null)
            onChanged()
        }
    }

    const onBindModel = async (engine: Engine) => {
        setBusyId(engine.id)
        setError(null)
        try {
            const bound = await bindEngineModel({engine_id: engine.id})
            setRowMessage(engine.id, `Model "${bound.display_name ?? bound.model}" ready in Models tab (profile "${bound.profile_name}").`)
        } catch (e) {
            setRowMessage(engine.id, errorReason(e, 'Could not create model binding.'), true)
        } finally {
            setBusyId(null)
            onChanged()
        }
    }

    const onDelete = async (engine: Engine) => {
        setError(null)
        try {
            await deleteEngine(engine.id)
        } catch (e) {
            setError(errorReason(e, 'Could not delete the engine.'))
        }
        onChanged()
    }

    const onSave = async (input: EngineIn) => {
        if (!editor) return
        if (editor.engine) {
            await updateEngine(editor.engine.id, input)
        } else {
            await createEngine(input)
        }
        onChanged()
    }

    const onDuplicate = (engine: Engine) => {
        setEditor({
            engine: null,
            initial: {
                name: `${engine.name} copy`,
                kind: engine.kind,
                command: [...engine.command],
                working_dir: engine.working_dir,
                env: {...engine.env},
                base_url: engine.base_url,
                health_path: engine.health_path,
                startup_timeout_secs: engine.startup_timeout_secs,
                stop_grace_secs: engine.stop_grace_secs,
                model_name: engine.model_name,
                context_length: engine.context_length,
                supports_vision: engine.supports_vision,
                supports_thinking: engine.supports_thinking,
                notes: engine.notes,
            },
        })
    }

    return (
        <Div className="models__section">
            <Label variant="secondary" className="models__heading" text="Built-in engine"/>
            <Div className={`models__model${builtinRunning ? ' models__profile--active' : ''}`}>
                <Div className="models__model-head">
                    <Label className="models__model-name" text="Built-in llama.cpp"/>
                    {isOwner ? (
                        <Button
                            variant="secondary"
                            text={showUpdater ? 'Hide updater' : updateAvailable ? `Update (${updates?.latest})` : 'Install / Update'}
                            onClicked={() => setShowUpdater((v) => !v)}
                        />
                    ) : null}
                </Div>
                <Label
                    variant="secondary"
                    className="models__meta"
                    text={[
                        'default engine for GGUF profiles',
                        installed ? `installed: ${installed.tag} (${installed.build})` : status?.binary ? status.binary : 'not installed',
                        builtinRunning ? 'running now' : null,
                        updateAvailable ? `newer release available: ${updates?.latest}` : null,
                    ].filter(Boolean).join(' · ')}
                />
                {isOwner && showUpdater ? (
                    <Div className="engines__updater">
                        <EngineSetup onInstalled={(next) => {
                            setInstalled(next)
                            onChanged()
                        }}/>
                    </Div>
                ) : null}
            </Div>

            <Div className="models__model-head">
                <Label variant="secondary" className="models__heading" text="Custom inference engines"/>
                {isOwner ? (
                    <Button variant="secondary" text="Add engine" onClicked={() => setEditor({engine: null})}/>
                ) : null}
            </Div>
            <Label
                variant="secondary"
                className="field__help models__heading-help"
                text="Bind any engine below to a launch profile (or click Add model) for automatic GPU swapping between llama.cpp, NoTensorStrata, vLLM, and external servers."
            />
            {error ? <Label variant="secondary" className="models__error" text={error}/> : null}

            {engines.length === 0 ? (
                <Label
                    variant="secondary"
                    text={isOwner
                        ? 'No custom engines configured yet — click Add engine to register a local server process or an external OpenAI endpoint.'
                        : 'No custom engines have been configured by the owner.'}
                />
            ) : null}

            {engines.map((engine) => {
                const active = status?.engine_id === engine.id && status.state === 'ready'
                const msg = messages[engine.id]
                const isBusy = busyId === engine.id
                return (
                    <Div key={engine.id} className={`models__model${active ? ' models__profile--active' : ''}`}>
                        <Div className="models__model-head">
                            <Label className="models__model-name" text={engine.name}/>
                            {isOwner ? (
                                <Div className="models__profile-actions">
                                    {active ? (
                                        <Button variant="secondary" text="Stop" disabled={busyId != null}
                                                onClicked={() => void onStop(engine)}/>
                                    ) : (
                                        <Button variant="secondary" text={isBusy ? 'Starting…' : 'Start'} disabled={busyId != null}
                                                onClicked={() => void onStart(engine)}/>
                                    )}
                                    <Button variant="secondary" text={isBusy ? 'Checking…' : 'Test'} disabled={busyId != null}
                                            onClicked={() => void onTest(engine)}/>
                                    <Button variant="secondary" text="Add model" disabled={busyId != null}
                                            onClicked={() => void onBindModel(engine)}/>
                                    <Button variant="secondary" text="Edit" disabled={busyId != null}
                                            onClicked={() => setEditor({engine})}/>
                                    <Button variant="secondary" text="Duplicate" disabled={busyId != null}
                                            onClicked={() => onDuplicate(engine)}/>
                                    <Button variant="secondary" text="Delete" disabled={busyId != null}
                                            onClicked={() => setRemoving(engine)}/>
                                </Div>
                            ) : null}
                        </Div>
                        <Label variant="secondary" className="models__meta" text={engineCapabilities(engine)}/>
                        {isOwner && engine.kind === 'managed_process' && engine.command.length > 0 ? (
                            <Label variant="secondary" className="models__meta engines__cmd"
                                   text={`$ ${engine.command.join(' ')}${engine.working_dir ? `  (in ${engine.working_dir})` : ''}`}/>
                        ) : null}
                        {engine.notes ? <Label variant="secondary" className="models__meta" text={engine.notes}/> : null}
                        {msg ? (
                            <Label variant="secondary" className={msg.bad ? 'models__error' : 'models__saved'} text={msg.text}/>
                        ) : null}
                    </Div>
                )
            })}

            <EngineEditorPopup
                open={editor != null}
                engine={editor?.engine ?? null}
                initial={editor?.initial ?? null}
                onSave={onSave}
                onClose={() => setEditor(null)}
            />
            <ConfirmPopup
                open={removing != null}
                title="Delete inference engine"
                message={removing
                    ? `Delete "${removing.name}"?${removing.profile_count > 0 ? ` ${removing.profile_count} launch profile${removing.profile_count === 1 ? '' : 's'} using it will revert to Built-in llama.cpp.` : ''}`
                    : ''}
                confirmLabel="Delete"
                onConfirm={() => removing && void onDelete(removing)}
                onClose={() => setRemoving(null)}
            />
        </Div>
    )
}
