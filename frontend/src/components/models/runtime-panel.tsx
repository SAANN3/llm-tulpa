import {useState} from 'react'
import {useNavigate} from 'react-router-dom'
import {ChevronDown, ChevronRight} from 'pixelarticons/react'
import {loadProfile} from '../../api/runtime/load'
import {restartRuntime} from '../../api/runtime/restart'
import {stopRuntime} from '../../api/runtime/stop'
import type {RuntimeStatus} from '../../api/runtime/types'
import {errorReason} from '../../utils/error-reason.ts'
import {useUptime} from '../../hooks/use-uptime.ts'
import {formatDurationShort} from '../../utils/format.ts'
import {ConfirmPopup} from '../popups/base/confirm-popup.tsx'
import {Button, Div, Label} from '../primitives'

export interface RuntimePanelProps {
    status: RuntimeStatus | null
    /** The loaded profile's name, when it is known */
    profileName: string | null
    isOwner: boolean
    /** The profile Load starts: the first of the user's default model; null when there is none */
    defaultProfileId: number | null
    onChanged: () => void
}

const HEADLINE: Record<RuntimeStatus['state'], string> = {
    stopped: 'Stopped — it loads when a chat needs it',
    starting: 'Loading the model — this can take a minute, keep the backend running',
    ready: 'Ready',
    failed: 'Failed to load',
    not_installed: 'llama.cpp is not installed',
    external: 'Using an external llama-server',
}

/** What the model server is doing right now, with where the model went and who is using it */
export const RuntimePanel = ({status, profileName, isOwner, defaultProfileId, onChanged}: RuntimePanelProps) => {
    const navigate = useNavigate()
    const [error, setError] = useState<string | null>(null)
    const [loading, setLoading] = useState(false)
    const [restarting, setRestarting] = useState(false)
    const [confirmRestart, setConfirmRestart] = useState(false)
    const [detailsOpen, setDetailsOpen] = useState(false)
    const uptime = useUptime(status?.uptime_secs ?? null)

    if (!status) return <Label variant="secondary" text="Asking the model server…"/>

    const onStop = async () => {
        setError(null)
        try {
            await stopRuntime()
        } catch (e) {
            setError(errorReason(e, 'Could not stop the model server.'))
        }
        onChanged()
    }

    const onRestart = async () => {
        setConfirmRestart(false)
        setError(null)
        setRestarting(true)
        try {
            await restartRuntime()
        } catch (e) {
            setError(errorReason(e, 'Could not restart the model server.'))
        } finally {
            setRestarting(false)
            onChanged()
        }
    }

    // Returns once the model is ready, which can take a minute; the state events refresh the panel meanwhile
    const onLoad = async () => {
        if (defaultProfileId == null) return
        setError(null)
        setLoading(true)
        try {
            await loadProfile(defaultProfileId)
        } catch (e) {
            setError(errorReason(e, 'Could not load the model.'))
        } finally {
            setLoading(false)
            onChanged()
        }
    }

    const {facts} = status
    const canLoad = status.state === 'stopped' || status.state === 'failed'
    const placed =
        facts.layers_offloaded != null && facts.layers_total != null
            ? `${facts.layers_offloaded}/${facts.layers_total} layers on the GPU`
            : null


    return (
        <Div className="models__runtime">
            <Div className="models__runtime-head">
                {status.state === 'ready' ? (
                    <button
                        type="button"
                        className={`models__state models__state--${status.state} models__state--toggle`}
                        onClick={() => setDetailsOpen(!detailsOpen)}
                        aria-expanded={detailsOpen}
                    >
                        <span>{HEADLINE[status.state]}</span>
                        {detailsOpen ? <ChevronDown className="models__state-chevron"/> : <ChevronRight className="models__state-chevron"/>}
                    </button>
                ) : (
                    <Label className={`models__state models__state--${status.state}`} text={HEADLINE[status.state]}/>
                )}
                <Div className="models__runtime-actions">
                    {canLoad ? (
                        <Button variant="secondary" text={loading ? 'Loading…' : 'Load'} disabled={loading || defaultProfileId == null}
                                onClicked={() => void onLoad()}/>
                    ) : null}
                    {isOwner && status.state === 'ready' ? (
                        <Button variant="secondary" text={restarting ? 'Restarting…' : 'Restart'} disabled={restarting}
                                onClicked={() => setConfirmRestart(true)}/>
                    ) : null}
                    {isOwner && status.state === 'ready' ? <Button variant="secondary" text="Stop" disabled={restarting} onClicked={() => void onStop()}/> : null}
                    {isOwner ? <Button variant="secondary" text="Log" onClicked={() => navigate('/models/log')}/> : null}
                </Div>
            </Div>

            {status.detail && status.state !== 'external' ? (
                <Label variant="secondary" className="models__error" text={status.detail}/>
            ) : null}
            {/* A failed load already shows its reason above; this is for what the state doesn't say (the model is in use, say) */}
            {error && status.state !== 'failed' ? <Label variant="secondary" className="models__error" text={error}/> : null}

            <Div className={`models__runtime-details${detailsOpen ? ' models__runtime-details--open' : ''}`}>
                {status.model || status.engine_name ? (
                    <Label variant="secondary" className="models__meta"
                           text={[
                               status.engine_name,
                               status.model && status.model !== status.engine_name
                                   ? (profileName && profileName !== status.engine_name ? `${status.model} · ${profileName}` : status.model)
                                   : profileName && profileName !== status.engine_name ? profileName : null,
                               status.base_url && status.engine_id != null ? status.base_url : null,
                               uptime != null ? `up ${formatDurationShort(uptime)}` : null,
                           ].filter(Boolean).join(' · ')}/>
                ) : null}
                {status.state === 'ready' ? (
                    <Label variant="secondary" className="models__meta"
                           text={[placed, facts.context_per_slot ? `context ${facts.context_per_slot}` : '',
                               ...facts.buffers.map((b) => `${b.name} ${Math.round(b.mib)} MiB`)].filter(Boolean).join(' · ')}/>
                ) : null}
                {status.state === 'ready' && status.placement ? (
                    <Label variant="secondary" className={status.placement.verdict === 'gpu' || status.placement.verdict === 'unknown' ? 'models__meta' : 'models__error'}
                           text={status.placement.summary}/>
                ) : null}
                {status.holders.length > 0 ? (
                    <Label variant="secondary" className="models__meta" text={`In use by ${status.holders.join(', ')}`}/>
                ) : null}
            </Div>
            <ConfirmPopup
                open={confirmRestart}
                title="Restart the model server"
                confirmLabel="Restart"
                message="The loaded engine stops and starts again with the same launch. A chat in the middle of a reply has to finish first."
                onConfirm={() => void onRestart()}
                onClose={() => setConfirmRestart(false)}
            />
        </Div>
    )
};
