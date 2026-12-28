import axios from 'axios'
import {useCallback, useEffect, useRef, useState} from 'react'
import {getMessages, type GetMessagesQuery} from '../api/chats/messages'
import {debugLog} from '../utils/debug.ts'
import {useServerEvent} from './use-server-events.ts'

const RETRY_DELAYS_MS = [1000, 3000, 8000]

/** Keep the caller (including a search jump) waiting for the same page across retries.
 * A failed HTTP read doesn't necessarily interrupt the event stream. */
export const useMessageRequest = (chatId: number) => {
    const [status, setStatus] = useState<'idle' | 'loading' | 'failed'>('idle')
    const active = useRef<AbortController | null>(null)
    const wake = useRef<(() => void) | null>(null)

    const cancel = useCallback(() => {
        active.current?.abort()
        active.current = null
        wake.current?.()
    }, [])

    useEffect(() => {
        setStatus('idle')
        return cancel
    }, [chatId, cancel])

    const retry = () => wake.current?.()
    useServerEvent('stream_open', retry)

    const read = useCallback(async (query: () => Omit<GetMessagesQuery, 'chatId'>) => {
        cancel()
        const controller = new AbortController()
        active.current = controller
        for (let attempt = 0; !controller.signal.aborted; attempt++) {
            const params = {chatId, ...query()}
            // A live update needs no loading banner or extra render of the whole timeline.
            setStatus(params.afterId == null ? 'loading' : 'idle')
            try {
                const result = await getMessages(params, controller.signal)
                if (controller.signal.aborted) return
                active.current = null
                setStatus('idle')
                return result
            } catch (error) {
                if (controller.signal.aborted) return
                const code = axios.isAxiosError(error) ? error.response?.status : undefined
                debugLog('history', params, 'attempt', attempt + 1, code ?? 'network error')
                setStatus('failed')
                const transient = !code || code >= 500 || code === 408 || code === 429
                const delay = transient ? RETRY_DELAYS_MS[attempt] : undefined
                await new Promise<void>((resolve) => {
                    const resume = () => {
                        window.clearTimeout(timer)
                        wake.current = null
                        resolve()
                    }
                    const timer = delay == null ? undefined : window.setTimeout(resume, delay)
                    wake.current = resume
                })
            }
        }
    }, [cancel, chatId])

    return {read, status, retry, pending: () => active.current != null}
}
