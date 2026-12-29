import {useCallback, useEffect, useRef, useState} from 'react'
import {rewindChat} from '../api/chats/rewind.ts'
import {useMessageRequest} from './use-message-request.ts'
import type {MessageOut} from '../api/chats/types'
import {peekPendingPrompt} from '../utils/pending-prompt.ts'
import {useServerEvent} from './use-server-events.ts'

const MESSAGES_PAGE_SIZE = 30

export type DisplayMessage =
    | {
    id?: number
    role: 'user' | 'assistant'
    plugin_source?: string | null
    content: string
    created_at: string
    thinking?: string | null
    thought_duration_ms?: number | null
    images?: string[]
    file_ids?: number[]
    prompt_tokens?: number | null
    eval_tokens?: number | null
}
    | {
    id?: number
    role: 'tool';
    content: unknown;
    tool_name: string | null;
    created_at: string;
    arguments: Record<string, unknown>
    /** Pictures the tool handed to the model (`llm.read_image`), shown under its header */
    images?: string[]
}
    | { id?: number; role: 'notice'; content: string; created_at: string }

/**
 * The arguments of the tool calls a page of messages made, handed to the tool messages that answer them
 * in order. Kept between pages: a reply's calls can be in one fetch and their results in the next.
 */
interface ToolArgsQueue {
    args: Record<string, unknown>[]
}

/** Maps a fetched page of messages (oldest first) to display form, pairing each tool message with its call arguments */
const toDisplayMessages = (page: MessageOut[], queue: ToolArgsQueue = {args: []}): DisplayMessage[] => {
    return page.map((m) => {
        if (m.role === 'assistant' && m.tool_calls.length > 0) {
            queue.args = m.tool_calls.map((call) => call.arguments)
        }
        if (m.role === 'tool') {
            return {
                id: m.id,
                role: 'tool',
                content: m.content,
                tool_name: m.tool_name,
                created_at: m.created_at,
                arguments: queue.args.shift() ?? {},
                images: m.images,
            }
        }
        if (m.role === 'notice') {
            return {id: m.id, role: 'notice', content: m.content, created_at: m.created_at}
        }
        return {
            id: m.id,
            role: m.role as 'user' | 'assistant',
            plugin_source: m.plugin_source,
            content: m.content,
            created_at: m.created_at,
            thinking: m.thinking,
            thought_duration_ms: m.thought_duration_ms,
            images: m.images,
            file_ids: m.file_ids,
            prompt_tokens: m.prompt_tokens ?? null,
            eval_tokens: m.eval_tokens ?? null,
        }
    })
};

/** The newest stored message's id, 0 for a chat with none: what `fetchNew` asks for the messages after */
const lastStoredId = (list: DisplayMessage[]): number =>
    list.reduce((max, m) => (m.id != null && m.id > max ? m.id : max), 0)

/** A chat's message timeline: pages of it, and the messages the backend stores while a run goes on */
export const useMessages = (chatId: number, onAppended?: () => void) => {
    const [messages, setMessages] = useState<DisplayMessage[]>([])
    const page = useMessageRequest(chatId)
    // Reading the tail must not cancel an older page being fetched during a run.
    const updates = useMessageRequest(chatId)
    const [loadedChatId, setLoadedChatId] = useState<number | null>(null)
    const onAppendedRef = useRef(onAppended)
    onAppendedRef.current = onAppended

    const chatIdRef = useRef(chatId)
    chatIdRef.current = chatId
    const trackedChatIdRef = useRef<number | null>(null)
    const skipInitialFetchRef = useRef(false)
    if (trackedChatIdRef.current !== chatId) {
        trackedChatIdRef.current = chatId
        skipInitialFetchRef.current = peekPendingPrompt(chatId) != null
    }

    // A scroll and a search jump can ask for the same page at the same time.
    const olderRef = useRef<Promise<boolean> | null>(null)
    const messagesRef = useRef(messages)
    messagesRef.current = messages
    const totalRef = useRef(0)
    const queueRef = useRef<ToolArgsQueue>({args: []})
    const readyRef = useRef(false)
    const wantNewRef = useRef(false)
    const fetchingNewRef = useRef<symbol | null>(null)
    const fetchAgainRef = useRef(false)
    // Messages taken off the screen that the backend still holds for a moment (a reply being regenerated): `fetchNew` must not bring them back
    const hiddenIdsRef = useRef(new Set<number>())

    /** Reads the messages newer than the last one shown. Called when the backend says it stored some; calls that arrive while one is in flight make it look once more */
    const fetchNew = async () => {
        const forChatId = chatIdRef.current
        // The chat's first page isn't here yet: it is read newest-first and would show these twice
        if (!readyRef.current) {
            wantNewRef.current = true
            return
        }
        if (fetchingNewRef.current) {
            fetchAgainRef.current = true
            return
        }
        const request = Symbol()
        fetchingNewRef.current = request
        try {
            do {
                fetchAgainRef.current = false
                const result = await updates.read(() => ({afterId: lastStoredId(messagesRef.current)}))
                if (!result || chatIdRef.current !== forChatId) return
                const known = new Set(messagesRef.current.map((m) => m.id))
                const added = toDisplayMessages([...result.messages].reverse(), queueRef.current)
                    .filter((m) => !known.has(m.id) && !(m.id != null && hiddenIdsRef.current.has(m.id)))
                totalRef.current = result.total
                if (added.length > 0) {
                    messagesRef.current = [...messagesRef.current, ...added]
                    setMessages(messagesRef.current)
                    // LazyList follows replies at the bottom and keeps the reader's place further up.
                    if (added.some(message => message.role === 'user')) onAppendedRef.current?.()
                }
            } while (fetchAgainRef.current)
        } finally {
            if (fetchingNewRef.current === request) fetchingNewRef.current = null
        }
    }
    const fetchNewRef = useRef(fetchNew)
    fetchNewRef.current = fetchNew

    const readPage = page.read
    const reload = useCallback(async () => {
        olderRef.current = null
        const result = await readPage(() => ({limit: MESSAGES_PAGE_SIZE}))
        if (!result || chatIdRef.current !== chatId) return
        const queue: ToolArgsQueue = {args: []}
        const shown = toDisplayMessages([...result.messages].reverse(), queue)
        queueRef.current = queue
        hiddenIdsRef.current.clear()
        messagesRef.current = shown
        totalRef.current = result.total
        setMessages(shown)
        if (!readyRef.current) {
            setLoadedChatId(chatId)
            readyRef.current = true
            onAppendedRef.current?.()
        }
        // What was stored while the first page was being read
        if (wantNewRef.current) {
            wantNewRef.current = false
            void fetchNewRef.current()
        }
    }, [chatId, readPage])

    useEffect(() => {
        readyRef.current = skipInitialFetchRef.current
        setLoadedChatId(readyRef.current ? chatId : null)
        queueRef.current = {args: []}
        hiddenIdsRef.current.clear()
        messagesRef.current = []
        totalRef.current = 0
        setMessages([])
        fetchingNewRef.current = null
        fetchAgainRef.current = false
        // A new chat made for the home page's prompt receives its messages as they are stored.
        if (!readyRef.current) void reload()

        return () => {
            wantNewRef.current = false
        }
    }, [chatId, reload])

    // A rewind or a regenerate somewhere else (another tab, another device) took these out of the chat. Here they may
    // be gone already (this page did it), and then nothing changes.
    useServerEvent('messages_removed', (event) => {
        if (event.chat_id !== chatIdRef.current) return
        const gone = new Set(event.message_ids)
        event.message_ids.forEach((id) => hiddenIdsRef.current.add(id))
        const kept = messagesRef.current.filter((m) => m.id == null || !gone.has(m.id))
        const removedHere = messagesRef.current.length - kept.length
        if (removedHere === 0) return
        messagesRef.current = kept
        totalRef.current -= removedHere
        setMessages(kept)
    })

    const readOlder = async (): Promise<boolean> => {
        const result = await readPage(() => ({skip: messagesRef.current.length, limit: MESSAGES_PAGE_SIZE}))
        if (!result || chatIdRef.current !== chatId) return false
        // A live reply can shift the offset while this page is in flight.
        const firstId = messagesRef.current[0]?.id
        const older = toDisplayMessages([...result.messages].reverse().filter(m => firstId == null || m.id < firstId))
        totalRef.current = result.total
        messagesRef.current = [...older, ...messagesRef.current]
        setMessages(messagesRef.current)
        return older.length > 0
    }

    const loadOlder = async (): Promise<boolean> => {
        if (olderRef.current) return olderRef.current
        if (!readyRef.current || page.pending() || messagesRef.current.length >= totalRef.current) return false

        const pending = readOlder()
        olderRef.current = pending
        try {
            return await pending
        } finally {
            if (olderRef.current === pending) olderRef.current = null
        }
    }

    /** Takes a message off the screen (not out of the chat): a reply the backend replaces once its new one is stored */
    const hideMessage = (messageId: number) => {
        hiddenIdsRef.current.add(messageId)
        messagesRef.current = messagesRef.current.filter((m) => m.id !== messageId)
        totalRef.current -= 1
        setMessages(messagesRef.current)
    }

    /** Removes a message and everything after it, in the backend and on screen. Throws (with nothing removed) when the backend refuses, e.g. because a tool was used from there on. */
    const rewind = async (messageId: number) => {
        const requestChatId = chatId
        const deleted = await rewindChat(chatId, messageId)
        if (chatIdRef.current !== requestChatId) return

        const start = messagesRef.current.findIndex((m) => m.id === messageId)
        if (start < 0) return
        messagesRef.current = messagesRef.current.slice(0, start)
        totalRef.current -= deleted
        setMessages(messagesRef.current)
    }

    const ready = loadedChatId === chatId
    const failed = page.status === 'failed' ? page : updates.status === 'failed' ? updates : null
    return {
        messages: ready ? messages : [], ready, loadOlder, fetchNew, reload, hideMessage, rewind,
        loadingHistory: page.status === 'loading',
        retryHistory: failed?.retry,
    }
};
