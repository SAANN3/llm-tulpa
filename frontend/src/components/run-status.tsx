import {useState} from 'react'
import {ChevronDown} from 'pixelarticons/react'
import type {StopTarget} from '../api/agent/types'
import {ContextMenu} from './popups/base/context-menu'
import {ConfirmPopup} from './popups/base/confirm-popup'
import '../styles/run-status.scss'
import type {TurnView} from '../hooks/use-turn.ts'
import {useSecondsSince} from '../hooks/use-seconds-since.ts'
import {formatDurationShort, formatTokenCount} from '../utils/format.ts'
import {Button, Div} from './primitives'
import {RunActivity} from './run-activity/run-activity.tsx'

export interface RunStatusProps {
    view: TurnView
    /** The reply being written has got to its text: the thinking is over */
    writing: boolean
    onStop: (target: StopTarget) => Promise<void>
}

const StopControls = ({count, onStop}: {count: number; onStop: RunStatusProps['onStop']}) => {
    const [menu, setMenu] = useState<{x: number; y: number} | null>(null)
    const [confirm, setConfirm] = useState<'queue' | 'all' | null>(null)
    const [busy, setBusy] = useState(false)
    const stop = async (target: StopTarget) => {
        if (busy) return
        setBusy(true)
        try {
            await onStop(target)
        } finally {
            setBusy(false)
        }
    }
    const action = confirm === 'all' ? 'Stop all' : 'Clear queue'
    const waiting = `${count} waiting message${count === 1 ? '' : 's'}`
    return (
        <Div className="run-status__stop">
            <Button variant="secondary" disabled={busy} text={count ? 'Stop current' : 'Stop'}
                    onClicked={() => void stop('current')}/>
            {count > 0 ? <>
                <Button variant="secondary" className="run-status__menu" title="Queue actions" disabled={busy} onClicked={event => {
                    const rect = event.currentTarget.getBoundingClientRect()
                    setMenu({x: rect.right, y: rect.top - 6})
                }}>
                    <ChevronDown width={16} height={16}/>
                </Button>
                <ContextMenu position={menu} corner="bottom-right" onClose={() => setMenu(null)} items={[
                    {label: 'Clear queue', onSelect: () => setConfirm('queue')},
                    {label: 'Stop all', danger: true, onSelect: () => setConfirm('all')},
                ]}/>
                <ConfirmPopup open={confirm != null} title={`${action}?`} confirmLabel={action}
                              message={confirm === 'all' ? `Stop the current run and delete ${waiting}?` : `Delete ${waiting}? The current run will continue.`}
                              onClose={() => setConfirm(null)} onConfirm={() => confirm && void stop(confirm)}/>
            </> : null}
        </Div>
    )
}

/** Where the next reply will land while a run is going: what it is doing now (reading the chat, the model thinking or writing, a compaction, a tool running, or waiting for the user), how long the run has been going and what it has spent, with the stop button */
export function RunStatus({view, writing, onStop}: RunStatusProps) {
    const elapsed = useSecondsSince(view.startedAt ? Date.parse(view.startedAt) : null)
    const toolElapsed = useSecondsSince(view.toolStartedAt)
    const waiting = view.status === 'waiting_for_permission'
    const reading = view.call?.prompt != null && view.call.generation == null

    const doing = waiting
        ? 'Waiting for your answer'
        : view.runningTool != null
            ? `Running ${view.runningTool} (${formatDurationShort(toolElapsed)})`
            : view.steps.length > 0
                ? view.steps[view.steps.length - 1].title
                : reading
                    ? 'Reading the chat'
                    : view.call?.generation != null
                        ? writing ? 'Writing the reply' : 'Thinking'
                        : 'Thinking...'
    // evalTokens only grows when a step ends: the reply being written counts too, so the total is live
    const written = view.evalTokens + (view.call?.kind === 'reply' ? view.call.generation?.tokens ?? 0 : 0)
    const spent = [
        view.startedAt != null ? formatDurationShort(elapsed) : null,
        written > 0 ? `${formatTokenCount(written)} tokens` : null,
        view.stepLimit != null && view.step > 0 ? `step ${view.step} of ${view.stepLimit}` : null,
    ].filter((part) => part != null)

    return (
        <Div className="vbox run-status">
            {/* Keeps moving while it waits for the user too: the run is still open, only paused on their answer */}
            <RunActivity title={doing} spent={spent} call={waiting || view.runningTool != null ? null : view.call} lists={waiting ? [] : view.steps}/>
            <StopControls key={`${view.startedAt ?? view.lastEnd?.started_at ?? view.status}-${view.queued.length > 0}`} count={view.queued.length} onStop={onStop}/>
        </Div>
    )
}
