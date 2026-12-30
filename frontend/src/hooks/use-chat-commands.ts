import {useEffect, useRef, useState, type KeyboardEvent} from 'react'
import {useNavigate} from 'react-router-dom'
import {listCommands} from '../api/commands/list'
import {executeCommand} from '../api/commands/execute'
import type {CommandDefinition, CommandInput, CommandOption, CommandResult} from '../api/commands/types'
import {errorReason} from '../utils/error-reason'

interface Response {
    name: string
    result: CommandResult
}

export const useChatCommands = (chatId: number | undefined, value: string, insert: (text: string) => void) => {
    const navigate = useNavigate()
    // Match only the first word. Absolute paths and multiline messages stay ordinary drafts.
    const token = chatId != null && !value.includes('\n') ? /^\/([a-z0-9_.-]*)(?:\s|$)/.exec(value)?.[1] : undefined
    const active = token !== undefined
    const [catalog, setCatalog] = useState<CommandDefinition[]>([])
    const [index, setIndex] = useState(0)
    const [dismissed, setDismissed] = useState(false)
    const [busy, setBusy] = useState(false)
    const [response, setResponse] = useState<Response | null>(null)
    const [error, setError] = useState<string | null>(null)
    const pending = useRef<CommandInput | null>(null)

    useEffect(() => {
        setBusy(false)
        setIndex(0)
        setDismissed(false)
        setResponse(null)
        setError(null)
        return () => { pending.current = null }
    }, [chatId])

    useEffect(() => {
        setDismissed(false)
        setError(null)
        if (value) {
            setIndex(0)
            setResponse(null)
        }
    }, [value])

    useEffect(() => {
        if (!active) return
        const controller = new AbortController()
        listCommands(controller.signal).then(items => {
            if (!controller.signal.aborted) setCatalog(items)
        }).catch(e => {
            if (!controller.signal.aborted) setError(errorReason(e, 'Could not load commands.'))
        })
        return () => {
            controller.abort()
            setCatalog([])
        }
    }, [active, chatId])

    const matches = active && !dismissed && !busy && !error && value === '/' + token
        ? catalog.filter(command => command.name.startsWith(token))
        : []
    const exact = active ? catalog.find(command => command.name === token) : undefined
    const hint = !dismissed && !busy && !error && matches.length === 0 ? exact : undefined

    const complete = (command: CommandDefinition) => {
        insert('/' + command.name + ' ')
    }

    const close = () => {
        setResponse(null)
        setError(null)
        setDismissed(true)
    }

    const run = async (name: string, input: CommandInput) => {
        if (chatId == null || pending.current) return
        pending.current = input
        setBusy(true)
        setError(null)
        try {
            const result = await executeCommand(chatId, input)
            // Navigation can leave a request in flight. Its result belongs to the old chat.
            if (pending.current !== input) return
            if (input.type === 'line') insert('')
            if (result.type === 'open_chat') {
                navigate(`/chat?id=${result.chat_id}`)
                return
            }
            setIndex(result.type === 'select' ? Math.max(0, result.options.findIndex(option => option.selected)) : 0)
            setResponse({name, result})
        } catch (e) {
            if (pending.current === input) setError(errorReason(e, 'Command failed.'))
        } finally {
            if (pending.current === input) {
                pending.current = null
                setBusy(false)
            }
        }
    }

    const submit = (attached: boolean) => {
        if (attached) setError('Remove attachments to run a command, or start with // to send a message.')
        else if (!token) setError('Choose a command or start with // to send a message.')
        else void run(token, {type: 'line', line: value})
    }

    const choose = (option: CommandOption) => {
        if (response) void run(response.name, {type: 'named', name: response.name, arguments: option.arguments})
    }

    // Enter belongs to the composer so touch keyboards keep their normal newline behavior.
    const keyDown = (event: KeyboardEvent, submit: boolean) => {
        if (busy || event.shiftKey || event.altKey || event.metaKey) return false
        const match = matches[index]
        if (match && (event.key === 'Tab' || (submit && match.name !== token))) {
            complete(match)
            return true
        }
        const result = response?.result
        if (submit && result?.type === 'select' && result.options[index]) {
            choose(result.options[index])
            return true
        }
        return false
    }

    const message = chatId != null && value.startsWith('//') ? value.slice(1) : value
    return {active, message, index, setIndex, matches, token, hint, complete, keyDown, response, error, busy, submit, choose, close}
}
